// 静态审计：t()/translate()/tn() 调用传入的占位符必须与词典一致。
// 覆盖两类常见漏传：无参数调用但词典含占位符；传了对象但键名与词典占位符不匹配。
import fs from "node:fs";
import path from "node:path";
import ts from "typescript";

const ROOT = process.cwd();
const SRC = path.join(ROOT, "src");
const LOCALE = "zh-CN";
const CALL_NAMES = new Set(["t", "translate", "tn"]);

function collect(dir, skipDirs, accept) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (skipDirs.has(entry.name)) continue;
      out.push(...collect(full, skipDirs, accept));
      continue;
    }
    if (accept(entry.name)) out.push(full);
  }
  return out;
}

function parse(file) {
  return ts.createSourceFile(
    file,
    fs.readFileSync(file, "utf8"),
    ts.ScriptTarget.Latest,
    true,
    file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS
  );
}

function loadDictionary() {
  const dir = path.join(ROOT, "src/i18n/locales", LOCALE);
  const entries = new Map();
  for (const name of fs.readdirSync(dir).filter((n) => n.endsWith(".ts")).sort()) {
    const file = path.join(dir, name);
    const source = parse(file);
    let object;
    const visit = (node) => {
      if (ts.isVariableDeclaration(node) && ts.isIdentifier(node.name) && node.initializer) {
        const init = ts.isAsExpression(node.initializer)
          ? node.initializer.expression
          : node.initializer;
        if (ts.isObjectLiteralExpression(init)) object = init;
      }
      ts.forEachChild(node, visit);
    };
    visit(source);
    if (!object) continue;
    for (const prop of object.properties) {
      if (!ts.isPropertyAssignment(prop) || !ts.isStringLiteral(prop.name)) continue;
      const key = prop.name.text;
      const text =
        ts.isStringLiteral(prop.initializer) || ts.isNoSubstitutionTemplateLiteral(prop.initializer)
          ? prop.initializer.text
          : prop.initializer.getText(source);
      entries.set(key, text);
    }
  }
  return entries;
}

function placeholders(text) {
  return [...new Set([...text.matchAll(/\{([A-Za-z0-9_]+)\}/g)].map((m) => m[1]))].sort();
}

function lineOf(source, node) {
  return source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1;
}

function objectKeys(node, source) {
  if (!ts.isObjectLiteralExpression(node)) return null;
  const keys = new Set();
  for (const prop of node.properties) {
    if (ts.isSpreadAssignment(prop) || prop.name && ts.isComputedPropertyName(prop.name)) {
      return null;
    }
    if (ts.isPropertyAssignment(prop) || ts.isShorthandPropertyAssignment(prop)) {
      if (ts.isIdentifier(prop.name) || ts.isStringLiteral(prop.name)) {
        keys.add(prop.name.text);
      } else {
        return null;
      }
    }
  }
  return keys;
}

const dictionary = loadDictionary();
const files = collect(
  SRC,
  new Set(["i18n", "node_modules"]),
  (name) => /\.tsx?$/.test(name) && !/\.test\.tsx?$/.test(name)
);

const violations = [];

for (const file of files) {
  const rel = path.relative(ROOT, file).replace(/\\/g, "/");
  const source = parse(file);
  const visit = (node) => {
    if (ts.isCallExpression(node) && ts.isIdentifier(node.expression)) {
      const name = node.expression.text;
      if (CALL_NAMES.has(name)) {
        const first = node.arguments[0];
        const key =
          first && (ts.isStringLiteral(first) || ts.isNoSubstitutionTemplateLiteral(first))
            ? first.text
            : null;
        if (key) {
          const isPlural = name === "tn";
          const expected = isPlural
            ? [
                ...new Set(
                  [`${key}.one`, `${key}.other`, key].flatMap((candidate) =>
                    dictionary.has(candidate) ? placeholders(dictionary.get(candidate)) : []
                  )
                ),
              ].sort()
            : placeholders(dictionary.get(key) ?? "");

          if (expected.length > 0) {
            const varsArg = isPlural ? node.arguments[2] : node.arguments[1];
            let provided = null;
            if (
              !varsArg ||
              (ts.isIdentifier(varsArg) && varsArg.text === "undefined") ||
              varsArg.kind === ts.SyntaxKind.NullKeyword
            ) {
              provided = new Set();
            } else if (ts.isObjectLiteralExpression(varsArg)) {
              provided = objectKeys(varsArg, source);
            }
            if (provided) {
              if (isPlural) provided.add("count");
              const missing = expected.filter((p) => !provided.has(p));
              const extra = isPlural
                ? []
                : [...provided].filter((p) => !expected.includes(p));
              if (missing.length > 0 || extra.length > 0) {
                const parts = [];
                if (missing.length > 0) parts.push(`缺少 {${missing.join("}, {")}}`);
                if (extra.length > 0) parts.push(`多余 {${extra.join("}, {")}}`);
                violations.push(`${rel}:${lineOf(source, node)} ${name}("${key}") ${parts.join("；")}`);
              }
            }
          }
        }
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
}

if (violations.length > 0) {
  console.error(`[i18n] ${violations.length} placeholder issue(s):`);
  for (const line of violations) console.error(`  ${line}`);
  process.exit(1);
}

console.log(`[i18n] t()/translate()/tn() placeholders match ${LOCALE} dictionary`);
