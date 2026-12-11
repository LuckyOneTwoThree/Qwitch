// 校验 Rust 下发的所有 ERR_* 业务码都在三语词典里有 err.* 文案。
// ERR_UNIFIED_* 由 src/i18n/unifiedErrors.ts 独立码表负责，不在此处校验。
import fs from "node:fs";
import path from "node:path";

const root = process.cwd();
const locales = ["zh-CN", "zh-TW", "en"];
const dictionaries = new Map();

for (const locale of locales) {
  // 词典按域拆分成目录：把所有域文件拼起来扫，等价于原来的单文件大对象
  const dir = path.join(root, "src/i18n/locales", locale);
  const source = fs
    .readdirSync(dir)
    .filter((name) => name.endsWith(".ts"))
    .sort()
    .map((name) => fs.readFileSync(path.join(dir, name), "utf8"))
    .join("\n");
  const keys = new Set(
    [...source.matchAll(/"err\.([a-z0-9_]+)"\s*:/g)].map((match) => match[1])
  );
  dictionaries.set(locale, keys);
}

const emitted = new Map();
const walk = (dir) => {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (entry.name !== "target") walk(full);
      continue;
    }
    if (!entry.name.endsWith(".rs")) continue;
    const source = fs.readFileSync(full, "utf8");
    for (const match of source.matchAll(/ERR_[A-Z][A-Z0-9_]*/g)) {
      const code = match[0];
      if (code.startsWith("ERR_UNIFIED_")) continue;
      if (!emitted.has(code)) emitted.set(code, []);
      emitted.get(code).push(path.relative(root, full));
    }
  }
};
walk(path.join(root, "src-tauri/src"));

const missing = [];
for (const code of emitted.keys()) {
  const key = code.slice(4).toLowerCase();
  for (const locale of locales) {
    if (!dictionaries.get(locale).has(key)) {
      missing.push(`${code} -> err.${key} (${locale})`);
    }
  }
}

const extra = [];
for (const key of dictionaries.get("zh-CN")) {
  if (!emitted.has(`ERR_${key.toUpperCase()}`)) extra.push(key);
}

if (missing.length > 0) {
  console.error(`[i18n] ${missing.length} missing error-code translations:`);
  for (const line of missing) console.error(`  ${line}`);
  process.exit(1);
}

if (extra.length > 0) {
  console.warn(`[i18n] ${extra.length} err.* keys have no matching Rust code (legacy?):`);
  for (const key of extra) console.warn(`  err.${key}`);
}

console.log(`[i18n] ${emitted.size} ERR_* codes covered in ${locales.join(" / ")}`);
