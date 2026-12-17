#!/usr/bin/env node
// Phase 0（T0.5）：插件耦合度统计报表。
//
// 用法：
//   node scripts/plugin-coupling-report.mjs          # Markdown 表格
//   node scripts/plugin-coupling-report.mjs --json   # JSON（供 CI / 对比历史）
//
// 目的：把方案里的行数、TargetAgentId 引用、厂商硬编码与前端硬编码统一由脚本生成，
// 避免人工统计漂移。脚本只读源码，不修改任何文件。

import fs from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

const LINE_FILES = [
  ["src-tauri/src/providers/doubaowork/mod.rs", "providers/doubaowork/mod.rs"],
  ["src-tauri/src/providers/trae_cn/mod.rs", "providers/trae_cn/mod.rs"],
  ["src-tauri/src/providers/codearts/mod.rs", "providers/codearts/mod.rs"],
  ["src-tauri/src/providers/workbuddy/mod.rs", "providers/workbuddy/mod.rs"],
  ["src-tauri/src/providers/workbuddy_ai/mod.rs", "providers/workbuddy_ai/mod.rs"],
  ["src-tauri/src/providers/lobsterai/mod.rs", "providers/lobsterai/mod.rs"],
  ["src-tauri/src/providers/qoder_cn/mod.rs", "providers/qoder_cn/mod.rs"],
  ["src-tauri/src/adapter/qoder_cosy.rs", "adapter/qoder_cosy.rs"],
  ["src-tauri/src/providers/minimax_code_cn/mod.rs", "providers/minimax_code_cn/mod.rs"],
  ["src-tauri/src/providers/codex_sub/mod.rs", "providers/codex_sub/mod.rs"],
  ["src-tauri/src/providers/claude_sub/mod.rs", "providers/claude_sub/mod.rs"],
  ["src-tauri/src/providers/github_copilot/mod.rs", "providers/github_copilot/mod.rs"],
  ["src-tauri/src/adapter/external.rs", "adapter/external.rs"],
  ["src-tauri/src/adapter/mod.rs", "adapter/mod.rs"],
  ["src-tauri/src/adapter/common.rs", "adapter/common.rs"],
  ["src-tauri/src/adapter/safe_storage.rs", "adapter/safe_storage.rs"],
  ["src-tauri/src/gateway/mod.rs", "gateway/mod.rs"],
  ["src-tauri/src/gateway/ir.rs", "gateway/ir.rs"],
  ["src-tauri/src/providers/doubaowork/protocol.rs", "providers/doubaowork/protocol.rs"],
  ["src-tauri/src/gateway/scheduler.rs", "gateway/scheduler.rs"],
  ["src-tauri/src/gateway/reasoning.rs", "gateway/reasoning.rs"],
  ["src-tauri/src/agent_wiring/mod.rs", "agent_wiring/mod.rs"],
  ["src-tauri/src/plugins/registry.rs", "plugins/registry.rs"],
  ["src-tauri/src/plugins/subprocess.rs", "plugins/subprocess.rs"],
  ["src-tauri/src/plugins/declarative.rs", "plugins/declarative.rs"],
  ["src-tauri/src/plugins/installer.rs", "plugins/installer.rs"],
  ["src-tauri/src/domain/pools.rs", "domain/pools.rs"],
  ["src-tauri/src/domain/agent_id.rs", "domain/agent_id.rs"],
  ["src-tauri/src/storage/model_discovery.rs", "storage/model_discovery.rs"],
  ["src-tauri/src/storage/pools.rs", "storage/pools.rs"],
  ["src-tauri/src/platform/mod.rs", "platform/mod.rs"],
];

const TARGET_AGENT_FILES = [
  "src-tauri/src/agent_wiring/mod.rs",
  "src-tauri/src/plugins/ingress/mod.rs",
  "src-tauri/src/gateway/mod.rs",
  "src-tauri/src/storage/pools.rs",
  "src-tauri/src/commands/pools.rs",
  "src-tauri/src/domain/pools.rs",
  "src-tauri/src/storage/api_providers.rs",
  "src-tauri/src/storage/tests.rs",
];

const VENDOR_FILES = [
  "src-tauri/src/gateway/mod.rs",
  "src-tauri/src/domain/pools.rs",
  "src-tauri/src/storage/model_discovery.rs",
  "src-tauri/src/platform/mod.rs",
  "src-tauri/src/plugins/registry.rs",
];

const FRONTEND_FILES = [
  "src/context/usePoolPrototypeStore.tsx",
  "src/domain/toolRegistry.ts",
  "src/pages/dashboard/agentToolRail.ts",
  "src/components/AgentBrandIcon.tsx",
  "src/components/ToolBrandIcon.tsx",
];

const VENDOR_RE =
  /"(trae_cn|workbuddy|workbuddy_ai|qoder_cn|minimax_code_cn|lobsterai|doubaowork|codearts|codex_sub|claude_sub|github_copilot)"/g;
const AGENT_RE =
  /(codex_desktop|claude_desktop|dsh|opencode|mimo|zcode|trae_cn|workbuddy|workbuddy_ai|qoder_cn|minimax_code_cn|lobsterai|doubaowork|codearts|codex_sub|claude_sub|github_copilot)/g;

function read(rel) {
  return fs.readFileSync(path.join(ROOT, rel), "utf8");
}

function lines(rel) {
  const text = read(rel);
  if (text.length === 0) return 0;
  return text.split("\n").length - (text.endsWith("\n") ? 1 : 0);
}

function matches(rel, re) {
  return (read(rel).match(re) ?? []).length;
}

const report = {
  generatedAt: new Date().toISOString(),
  lines: LINE_FILES.map(([rel, label]) => ({ label, lines: lines(rel) })),
  targetAgent: TARGET_AGENT_FILES.map((rel) => ({
    file: rel,
    occurrences: matches(rel, /TargetAgentId/g),
  })),
  vendorHardcodes: VENDOR_FILES.map((rel) => ({
    file: rel,
    occurrences: matches(rel, VENDOR_RE),
  })),
  frontendHardcodes: FRONTEND_FILES.map((rel) => ({
    file: rel,
    occurrences: matches(rel, AGENT_RE),
  })),
};

if (process.argv.includes("--json")) {
  process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
  process.exit(0);
}

function table(headers, rows) {
  const out = [`| ${headers.join(" | ")} |`, `| ${headers.map(() => "---").join(" | ")} |`];
  for (const row of rows) out.push(`| ${row.join(" | ")} |`);
  return out.join("\n");
}

const totalLines = report.lines.reduce((sum, item) => sum + item.lines, 0);
const totalTargetAgent = report.targetAgent.reduce((sum, item) => sum + item.occurrences, 0);
const totalVendor = report.vendorHardcodes.reduce((sum, item) => sum + item.occurrences, 0);
const totalFrontend = report.frontendHardcodes.reduce((sum, item) => sum + item.occurrences, 0);

console.log(`# Qwitch 插件耦合度报表\n`);
console.log(`生成时间：${report.generatedAt}\n`);
console.log(`## 模块行数\n`);
console.log(
  table(
    ["模块", "行数"],
    [...report.lines.map((item) => [item.label, item.lines]), ["**合计**", `**${totalLines}**`]],
  ),
);
console.log(`\n## TargetAgentId 引用\n`);
console.log(
  table(
    ["文件", "引用数"],
    [
      ...report.targetAgent.map((item) => [item.file, item.occurrences]),
      ["**合计**", `**${totalTargetAgent}**`],
    ],
  ),
);
console.log(`\n## 厂商 ID 硬编码\n`);
console.log(
  table(
    ["文件", "命中数"],
    [
      ...report.vendorHardcodes.map((item) => [item.file, item.occurrences]),
      ["**合计**", `**${totalVendor}**`],
    ],
  ),
);
console.log(`\n## 前端 Agent/Tool 硬编码\n`);
console.log(
  table(
    ["文件", "命中数"],
    [
      ...report.frontendHardcodes.map((item) => [item.file, item.occurrences]),
      ["**合计**", `**${totalFrontend}**`],
    ],
  ),
);
