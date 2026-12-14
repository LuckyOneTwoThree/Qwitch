// 规则 1：扫描 TSX 中直接写死的中文：JSX 文本节点与字符串属性（aria-label/title/placeholder 等）。
// 规则 2：扫描 `*_META` 元数据表里内嵌的中文字面量——这类表是「样式 + 文案」的常见藏身处，
//         可见文案必须走词典键（`t()`），否则中文会在英文界面直接漏出。
// 允许中文只存在于 t()/词典/测试/夹具；本脚本只检查产品代码。
import fs from "node:fs";
import path from "node:path";
import ts from "typescript";

const ROOT = process.cwd();
const SRC = path.join(ROOT, "src");
const CJK = /[\u4e00-\u9fff]/;

const isTest = (name) => /\.test\.tsx?$/.test(name);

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

// 规则 1 沿用既有范围：产品组件（不含 i18n 词典与 data 夹具）。
const componentFiles = collect(
  SRC,
  new Set(["i18n", "data", "node_modules"]),
  (name) => name.endsWith(".tsx") && !isTest(name)
);
// 规则 2 需要覆盖 data/：元数据表就在那里。
const metaFiles = collect(
  SRC,
  new Set(["i18n", "node_modules"]),
  (name) => /\.tsx?$/.test(name) && !isTest(name)
);

function parse(file) {
  return ts.createSourceFile(
    file,
    fs.readFileSync(file, "utf8"),
    ts.ScriptTarget.Latest,
    true,
    file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS
  );
}

function lineOf(source, node) {
  return source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1;
}

const violations = [];
for (const file of componentFiles) {
  const source = parse(file);
  const visit = (node) => {
    if (ts.isJsxText(node) && CJK.test(node.text.trim())) {
      violations.push(
        `${path.relative(ROOT, file)}:${lineOf(source, node)} JSX text: ${node.text.trim()}`
      );
    }
    if (
      ts.isJsxAttribute(node) &&
      node.initializer &&
      ts.isStringLiteral(node.initializer) &&
      CJK.test(node.initializer.text)
    ) {
      violations.push(
        `${path.relative(ROOT, file)}:${lineOf(source, node)} ${node.name.getText(source)}=${node.initializer.text}`
      );
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
}

const metaViolations = [];
for (const file of metaFiles) {
  const source = parse(file);
  const visit = (node) => {
    if (ts.isVariableStatement(node)) {
      for (const decl of node.declarationList.declarations) {
        if (
          !ts.isIdentifier(decl.name) ||
          !/_META$/.test(decl.name.text) ||
          !decl.initializer
        ) {
          continue;
        }
        const table = decl.name.text;
        const scan = (n) => {
          if (
            (ts.isStringLiteral(n) || ts.isNoSubstitutionTemplateLiteral(n)) &&
            CJK.test(n.text)
          ) {
            metaViolations.push(
              `${path.relative(ROOT, file)}:${lineOf(source, n)} ${table}: ${n.text}`
            );
          }
          ts.forEachChild(n, scan);
        };
        scan(decl.initializer);
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
}

if (violations.length) {
  console.error(`[i18n] ${violations.length} hardcoded CJK string(s) in JSX:`);
  for (const line of violations) console.error(`  ${line}`);
}
if (metaViolations.length) {
  console.error(
    `[i18n] ${metaViolations.length} hardcoded CJK string(s) in *_META table(s) (use a dictionary key + t() instead):`
  );
  for (const line of metaViolations) console.error(`  ${line}`);
}
if (violations.length || metaViolations.length) {
  process.exit(1);
}

console.log(
  `[i18n] no hardcoded CJK in ${componentFiles.length} TSX component file(s) and ${metaFiles.length} *_META table file(s)`
);
