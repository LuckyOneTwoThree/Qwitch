// 共享的词典解析工具：把 TS 词典对象字面量解码成真实字符串值。
import fs from "node:fs";
import path from "node:path";
import ts from "typescript";

export function readDictionaryEntries(file) {
  const source = ts.createSourceFile(
    file,
    fs.readFileSync(file, "utf8"),
    ts.ScriptTarget.Latest,
    true
  );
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
  if (!object) throw new Error(`${path.basename(file)}: dictionary object not found`);
  const entries = [];
  for (const prop of object.properties) {
    if (!ts.isPropertyAssignment(prop) || !ts.isStringLiteral(prop.name)) continue;
    const key = prop.name.text;
    const value =
      ts.isStringLiteral(prop.initializer) || ts.isNoSubstitutionTemplateLiteral(prop.initializer)
        ? prop.initializer.text
        : prop.initializer.getText(source);
    entries.push({ key, value });
  }
  return entries;
}

export function loadLocaleDictionary(root, locale) {
  const dir = path.join(root, "src/i18n/locales", locale);
  const entries = new Map();
  for (const name of fs.readdirSync(dir).filter((n) => n.endsWith(".ts")).sort()) {
    for (const { key, value } of readDictionaryEntries(path.join(dir, name))) {
      entries.set(key, value);
    }
  }
  return entries;
}
