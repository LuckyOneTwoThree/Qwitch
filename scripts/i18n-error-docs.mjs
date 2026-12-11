// 从 zh-CN / en 词典生成错误码文档，避免手工维护漂移。
import fs from "node:fs";
import path from "node:path";
import ts from "typescript";

const ROOT = process.cwd();

// 词典按域拆分成目录后，这里把该 locale 下所有域文件合并后再取 err.* 键，
// 等价于读原来的单文件大对象。
function load(locale) {
  const dir = path.join(ROOT, "src/i18n/locales", locale);
  const merged = {};
  for (const name of fs.readdirSync(dir).filter((n) => n.endsWith(".ts")).sort()) {
    const file = path.join(dir, name);
    const source = ts.createSourceFile(
      file,
      fs.readFileSync(file, "utf8"),
      ts.ScriptTarget.Latest,
      true
    );
    let object;
    const visit = (node) => {
      if (
        ts.isVariableDeclaration(node) &&
        ts.isIdentifier(node.name) &&
        node.initializer
      ) {
        const init = ts.isAsExpression(node.initializer)
          ? node.initializer.expression
          : node.initializer;
        if (ts.isObjectLiteralExpression(init)) object = init;
      }
      ts.forEachChild(node, visit);
    };
    visit(source);
    if (!object) throw new Error(`${locale}/${name}: dictionary object not found`);
    for (const p of object.properties) {
      if (!ts.isPropertyAssignment(p) || !ts.isStringLiteral(p.name)) continue;
      merged[p.name.text] = p.initializer.getText(source).slice(1, -1);
    }
  }
  return merged;
}

const zh = load("zh-CN");
const en = load("en");
const codes = Object.keys(zh)
  .filter((key) => key.startsWith("err."))
  .sort();

const groups = new Map();
for (const key of codes) {
  const code = key.slice(4).split(".")[0];
  const group = code.split("_")[0] || "other";
  if (!groups.has(group)) groups.set(group, []);
  groups.get(group).push(key);
}

const lines = [
  "# Qwitch 错误码",
  "",
  "> 由 `npm run docs:i18n` 从三语词典自动生成，请勿手工编辑。",
  "",
  `共 ${codes.length} 个错误码。`,
  "",
];

for (const [group, keys] of [...groups.entries()].sort((a, b) => a[0].localeCompare(b[0]))) {
  lines.push(`## ${group}`, "", "| Key | zh-CN | en |", "|---|---|---|");
  for (const key of keys) {
    const code = key.slice(4);
    lines.push(
      `| \`${code}\` | ${escapeCell(zh[key] ?? "")} | ${escapeCell(en[key] ?? "")} |`
    );
  }
  lines.push("");
}

function escapeCell(value) {
  return value.replace(/\|/g, "\\|").replace(/\n/g, " ");
}

fs.writeFileSync(path.join(ROOT, "docs/ERROR_CODES.md"), `${lines.join("\n")}\n`);
console.log(`[i18n] wrote docs/ERROR_CODES.md (${codes.length} codes)`);
