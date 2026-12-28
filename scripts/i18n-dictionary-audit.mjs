// 词典质量审计：键对齐、重复键、占位符、英文残留中文、繁中术语。
// 未使用键只告警，不阻断（存在 messageKey 等运行期动态键）。
import fs from "node:fs";
import path from "node:path";
import { readDictionaryEntries } from "./lib/i18n-dict.mjs";

const ROOT = process.cwd();
const LOCALES = ["zh-CN", "zh-TW", "en"];
const EN_CJK_ALLOW = new Set([
  "settings.general.languageZhCN",
  "settings.general.languageZhTW",
  "onboarding.langZhCNShort",
  "onboarding.langZhTWShort",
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

/**
 * 词典按域拆分后，每个 locale 是「一个汇总入口 + 若干域文件」。
 * 这里逐个域文件解析对象字面量后合并，等价于读原来的单文件大对象；
 * 同时校验汇总入口是否登记了每一个域文件——漏登记会让文案静默不生效。
 */
const wiringIssues = [];

function collectFrom(file, entries, duplicates) {
  for (const { key, value } of readDictionaryEntries(file)) {
    if (entries.has(key)) duplicates.push(key);
    entries.set(key, value);
  }
}

function loadDictionary(locale) {
  const dir = path.join(ROOT, "src/i18n/locales", locale);
  const entryFile = path.join(ROOT, "src/i18n/locales", `${locale}.ts`);
  const files = fs
    .readdirSync(dir)
    .filter((name) => name.endsWith(".ts"))
    .sort()
    .map((name) => path.join(dir, name));

  const entries = new Map();
  const duplicates = [];
  for (const file of files) collectFrom(file, entries, duplicates);

  const barrel = fs.readFileSync(entryFile, "utf8");
  for (const file of files) {
    const specifier = `"./${locale}/${path.basename(file, ".ts")}"`;
    if (!barrel.includes(specifier)) {
      wiringIssues.push(`${locale}: ${specifier} 未在汇总入口登记`);
    }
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
failures.push(...wiringIssues);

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
