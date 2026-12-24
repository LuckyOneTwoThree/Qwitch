#!/usr/bin/env node
/**
 * 文档「易变数字」审计。
 *
 * 背景：这份仓库曾出现同一事实在三处写成三个数（命令 94/95/109、Agent 6/8、
 * schemaVersion 2/3），因为文档把可枚举事实手抄成了数字。数字不会自动跟着
 * 代码走，只会静默变错；正确写法是指向真相源（常量名、函数名、文件路径）。
 *
 * 只扫「现行」文档：CHANGELOG 是历史事实、ERROR_CODES 是生成物，均豁免。
 */
import { execSync } from "node:child_process";
import { readFileSync } from "node:fs";

const ROOT = process.cwd();

const RULES = [
  {
    re: /schemaVersion:\s*\d+/g,
    hint: "改指 `plugins::MANIFEST_SCHEMA_VERSION`，不要写具体版本号",
  },
  {
    re: /\d+\s*个\s*(?:IPC\s*)?命令/g,
    hint: "改指 `src-tauri/src/lib.rs` 的 `generate_handler!`，不要写数量",
  },
  {
    re: /\d+\s+IPC\s+commands?/gi,
    hint: "改指 `generate_handler!`，不要写数量",
  },
  {
    re: /\d+\s*(?:大|个)\s*内置\s*(?:Agent|厂商|适配器|插件)/gi,
    hint: "改指 `create_builtin_ingress_plugins()` / `providers/mod.rs`，不要写数量",
  },
  {
    re: /\d+\s+built-?in\s+(?:agents?|providers?|adapters?|plugins?)/gi,
    hint: "point to the code as source of truth instead of a count",
  },
  {
    re: /\d+\s*条\s*(?:后端|结构化)?\s*`?ERR_/g,
    hint: "改指 `docs/ERROR_CODES.md`（生成物），不要写条数",
  },
  {
    re: /\d+\s+(?:backend\s+)?`?ERR_\*?`?\s+codes?/gi,
    hint: "point to docs/ERROR_CODES.md instead of a count",
  },
  {
    re: /\d+\s*组\s*(?:厂商|预设)/g,
    hint: "改指代码中的预设表，不要写组数",
  },
  {
    re: /\d+\s*个\s*内置订阅(?:工具|厂商)?/g,
    hint: "改指 `providers/mod.rs` 的 `ALL`，不要写数量",
  },
  {
    re: /\d+\s+built-?in\s+subscription\s+(?:tools?|providers?)/gi,
    hint: "point to `providers/mod.rs::ALL` instead of a count",
  },
  {
    re: /\d+\s*(?:个|组)?\s*(?:API\s*)?provider\s*presets?/gi,
    hint: "改指 `API_PROVIDER_PRESETS`，不要写数量",
  },
  {
    re: /\d+\s+presets\b/gi,
    hint: "point to `API_PROVIDER_PRESETS` instead of a count",
  },
  {
    re: /\d+\s*(?:类|个)\s*(?:备份)?资产/g,
    hint: "改指 `BackupPayload`，不要写数量",
  },
  {
    re: /\d+\s+data\s+classes?/gi,
    hint: "point to `BackupPayload` instead of a count",
  },
];

const EXEMPT = [/^CHANGELOG\.md$/, /^docs\/ERROR_CODES\.md$/, /^docs\/archive\//];

const files = execSync("git -c core.quotepath=false ls-files '*.md'", {
  cwd: ROOT,
  encoding: "utf8",
})
  .split("\n")
  .filter(Boolean)
  .filter((f) => !EXEMPT.some((re) => re.test(f)));

const hits = [];
for (const file of files) {
  const lines = readFileSync(`${ROOT}/${file}`, "utf8").split("\n");
  lines.forEach((line, i) => {
    for (const rule of RULES) {
      rule.re.lastIndex = 0;
      const m = rule.re.exec(line);
      if (m) hits.push({ file, line: i + 1, text: m[0], hint: rule.hint });
    }
  });
}

for (const h of hits) {
  console.error(`[error] ${h.file}:${h.line} "${h.text}" -> ${h.hint}`);
}
console.log(`docs-number-audit: ${files.length} 份文档，${hits.length} 处易变数字`);

if (hits.length > 0) {
  console.error("\n原则：文档写「以 X 为准」，不写 X 的具体值。");
  process.exit(1);
}
