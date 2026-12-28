// 从 zh-CN / en 词典生成错误码文档，避免手工维护漂移。
import fs from "node:fs";
import path from "node:path";
import { loadLocaleDictionary } from "./lib/i18n-dict.mjs";

const ROOT = process.cwd();

const zh = Object.fromEntries(loadLocaleDictionary(ROOT, "zh-CN"));
const en = Object.fromEntries(loadLocaleDictionary(ROOT, "en"));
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
