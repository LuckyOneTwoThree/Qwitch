// 词典质量审计：键对齐、重复键、占位符、英文残留中文、繁中术语。
// 未使用键只告警，不阻断（存在 messageKey 等运行期动态键）。
import fs from "node:fs";
import path from "node:path";
import ts from "typescript";

const ROOT = process.cwd();
const LOCALES = ["zh-CN", "zh-TW", "en"];
const EN_CJK_ALLOW = new Set([
  "settings.general.languageZhCN",
  "settings.general.languageZhTW",
]);
const TW_FORBIDDEN = [
  "账号",
  "插件",
  "网关",
  "设置",
  "默认",
  "网络",
  "保存",
  "加载",
  "删除",
  "创建",
  "错误",
  "日志",
  "客户端",
  "路径",
  "配置",
  "显式",
];

function loadDictionary(locale) {
  const file = path.join(ROOT, "src/i18n/locales", `${locale}.ts`);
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
  if (!object) throw new Error(`${locale}: dictionary object not found`);

  const entries = new Map();
  const duplicates = [];
  for (const prop of object.properties) {
    if (!ts.isPropertyAssignment(prop) || !ts.isStringLiteral(prop.name)) continue;
    const key = prop.name.text;
    if (entries.has(key)) duplicates.push(key);
    entries.set(key, prop.initializer.getText(source));
  }
  return { entries, duplicates };
}

function placeholders(text) {
  return [...new Set([...text.matchAll(/\{([A-Za-z0-9_]+)\}/g)].map((m) => m[1]))].sort();
}

const dictionaries = Object.fromEntries(LOCALES.map((l) => [l, loadDictionary(l)]));
const base = dictionaries["zh-CN"].entries;
const failures = [];

for (const locale of LOCALES) {
  const { duplicates } = dictionaries[locale];
  if (duplicates.length) failures.push(`${locale} duplicate keys: ${duplicates.join(", ")}`);
}

for (const locale of ["zh-TW", "en"]) {
  const keys = dictionaries[locale].entries;
  const missing = [...base.keys()].filter((k) => !keys.has(k));
  const extra = [...keys.keys()].filter((k) => !base.has(k));
  if (missing.length) failures.push(`${locale} missing keys: ${missing.slice(0, 10).join(", ")}`);
  if (extra.length) failures.push(`${locale} extra keys: ${extra.slice(0, 10).join(", ")}`);
}

for (const key of base.keys()) {
  const expected = placeholders(base.get(key));
  for (const locale of ["zh-TW", "en"]) {
    const actual = placeholders(dictionaries[locale].entries.get(key) ?? "");
    if (JSON.stringify(actual) !== JSON.stringify(expected)) {
      failures.push(`${locale} placeholder mismatch on ${key}: ${actual} != ${expected}`);
    }
  }
}

for (const [key, value] of dictionaries.en.entries) {
  if (!EN_CJK_ALLOW.has(key) && /[\u4e00-\u9fff]/.test(value)) {
    failures.push(`en contains CJK on ${key}`);
  }
}

for (const [key, value] of dictionaries["zh-TW"].entries) {
  for (const term of TW_FORBIDDEN) {
    if (value.includes(term)) failures.push(`zh-TW uses simplified term "${term}" on ${key}`);
  }
}

if (failures.length) {
  console.error(`[i18n] ${failures.length} dictionary issue(s):`);
  for (const line of failures) console.error(`  ${line}`);
  process.exit(1);
}

console.log(
  `[i18n] ${base.size} keys aligned across ${LOCALES.join(" / ")}; no duplicates, placeholder drift, English CJK, or zh-TW glossary violations`
);
