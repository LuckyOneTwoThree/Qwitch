// 扫描 TSX 中直接写死的中文：JSX 文本节点与字符串属性（aria-label/title/placeholder 等）。
// 允许中文只存在于 t()/词典/测试/夹具；本脚本只检查产品组件。
import fs from "node:fs";
import path from "node:path";
import ts from "typescript";

const ROOT = process.cwd();
const SRC = path.join(ROOT, "src");
const SKIP_DIRS = new Set(["i18n", "data", "node_modules"]);
const files = [];

function walk(dir) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (SKIP_DIRS.has(entry.name)) continue;
      walk(full);
      continue;
    }
    if (/\.tsx$/.test(entry.name) && !/\.test\.tsx$/.test(entry.name)) {
      files.push(full);
    }
  }
}

walk(SRC);

const violations = [];
for (const file of files) {
  const source = ts.createSourceFile(
    file,
    fs.readFileSync(file, "utf8"),
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TSX
  );
  const visit = (node) => {
    if (
      ts.isJsxText(node) &&
      /[\u4e00-\u9fff]/.test(node.text.trim())
    ) {
      violations.push(`${path.relative(ROOT, file)}:${lineOf(source, node)} JSX text: ${node.text.trim()}`);
    }
    if (
      ts.isJsxAttribute(node) &&
      node.initializer &&
      ts.isStringLiteral(node.initializer) &&
      /[\u4e00-\u9fff]/.test(node.initializer.text)
    ) {
      violations.push(
        `${path.relative(ROOT, file)}:${lineOf(source, node)} ${node.name.getText(source)}=${node.initializer.text}`
      );
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
}

function lineOf(source, node) {
  return source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1;
}

if (violations.length) {
  console.error(`[i18n] ${violations.length} hardcoded CJK string(s) in JSX:`);
  for (const line of violations) console.error(`  ${line}`);
  process.exit(1);
}

console.log(`[i18n] no hardcoded CJK in ${files.length} TSX component file(s)`);
