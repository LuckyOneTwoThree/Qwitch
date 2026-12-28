#!/usr/bin/env node
/**
 * 协议样本库审计：脱敏检查 + 样本/golden 配对检查。
 *
 * 回放本身由 Rust 测试完成（`cargo test --lib protocol_fixture_` 与 `phase0_`），
 * 这里只做不依赖 Rust 构建的快速门禁，让 CI 在编译前就能发现漏配 golden 或
 * 误提交真实凭据。
 */
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { findSensitiveViolations } from "./lib/fixture-sanitize.mjs";

const ROOT = process.cwd();
const SSE_DIR = join(ROOT, "src-tauri/tests/fixtures/sse");
const PROTOCOL_DIR = join(ROOT, "src-tauri/tests/fixtures/protocol");

const violations = [];

function walk(dir, out = []) {
  if (!existsSync(dir)) return out;
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    const stat = statSync(path);
    if (stat.isDirectory()) walk(path, out);
    else if (stat.isFile()) out.push(path);
  }
  return out;
}

function checkSanitized(path, text) {
  const rel = relative(ROOT, path);
  if (text.trim().length === 0) {
    violations.push(`${rel}: 样本为空`);
    return;
  }
  for (const violation of findSensitiveViolations(text)) {
    violations.push(`${rel}: ${violation}`);
  }
}

function requireGolden(samplePath, goldenPath, label) {
  if (!existsSync(goldenPath)) {
    violations.push(
      `${relative(ROOT, samplePath)}: 缺少 ${label} golden ${relative(ROOT, goldenPath)}`,
    );
  }
}

function checkPairing() {
  const sseUpstream = join(SSE_DIR, "upstream");
  if (existsSync(sseUpstream)) {
    for (const name of readdirSync(sseUpstream)) {
      if (!name.endsWith(".txt")) continue;
      const stem = name.slice(0, -".txt".length);
      requireGolden(join(sseUpstream, name), join(SSE_DIR, `${stem}.json`), "SSE");
    }
  }

  const pairs = [
    ["json/upstream", "json", ".golden.json"],
    ["catalog/upstream", "catalog", ".golden.json"],
    ["quota/upstream", "quota", ".golden.json"],
    ["auth/upstream", "auth", ".golden.json"],
    ["doubao", "doubao", ".golden.json"],
  ];
  for (const [upstreamRel, goldenRel, suffix] of pairs) {
    const dir = join(PROTOCOL_DIR, upstreamRel);
    if (!existsSync(dir)) {
      violations.push(`缺少样本目录 ${relative(ROOT, dir)}`);
      continue;
    }
    for (const name of readdirSync(dir)) {
      const path = join(dir, name);
      if (!statSync(path).isFile()) continue;
      if (upstreamRel === "doubao" && !name.endsWith(".txt")) continue;
      const stem = name.replace(/\.[^.]+$/, "");
      requireGolden(path, join(PROTOCOL_DIR, goldenRel, `${stem}${suffix}`), "协议");
    }
  }

  const requestsDir = join(PROTOCOL_DIR, "requests");
  if (existsSync(requestsDir)) {
    for (const name of readdirSync(requestsDir)) {
      if (!name.endsWith(".input.json")) continue;
      const stem = name.slice(0, -".input.json".length);
      requireGolden(
        join(requestsDir, name),
        join(requestsDir, `${stem}.golden.json`),
        "请求体",
      );
    }
  }

  const cases = join(PROTOCOL_DIR, "errors/cases.json");
  const classifications = join(PROTOCOL_DIR, "errors/classifications.golden.json");
  if (!existsSync(cases)) {
    violations.push("缺少错误分类样本 errors/cases.json");
  } else {
    requireGolden(cases, classifications, "错误分类");
  }
}

const files = [...walk(SSE_DIR), ...walk(PROTOCOL_DIR)];
if (files.length === 0) {
  violations.push("协议样本目录为空");
}
for (const path of files) {
  checkSanitized(path, readFileSync(path, "utf8"));
}
checkPairing();

for (const v of violations) console.error(`[error] ${v}`);
console.log(
  `protocol-fixture-audit: ${files.length} 份样本，${violations.length} 处问题`,
);
if (violations.length > 0) process.exit(1);
