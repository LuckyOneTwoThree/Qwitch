#!/usr/bin/env node
/**
 * 把真机录制的原始上游响应脱敏成可提交的协议样本。
 *
 * 用法：node scripts/sanitize-fixture.mjs <input> <output>
 *
 * 只做文本级替换，不解析协议结构：替换后仍保留原始 SSE/JSON 形状，便于回放。
 * 脱敏后若仍命中敏感模式会直接失败，避免把真实凭据带进仓库。
 */
import { readFileSync, writeFileSync } from "node:fs";

const [, , input, output] = process.argv;
if (!input || !output) {
  console.error("用法：node scripts/sanitize-fixture.mjs <input> <output>");
  process.exit(2);
}

let text = readFileSync(input, "utf8");

const SENSITIVE_KEYS = [
  "access_token",
  "refresh_token",
  "id_token",
  "oauth_token",
  "accessToken",
  "refreshToken",
  "sessionid",
  "sid_tt",
  "ttwid",
  "uid_tt",
  "cookie",
  "Cookie",
  "authorization",
  "Authorization",
  "api_key",
  "apiKey",
  "secret",
  "password",
  "token",
];

const ID_KEYS = [
  "conversation_id",
  "local_conversation_id",
  "message_id",
  "local_message_id",
  "block_id",
  "unique_key",
  "request_id",
  "session_id",
  "device_id",
  "machine_id",
  "account_id",
  "user_id",
  "uid",
  "trace_id",
];

function escapeRe(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

for (const key of SENSITIVE_KEYS) {
  const escaped = escapeRe(key);
  // JSON 形态（含被转义进字符串里的 JSON）
  text = text.replace(
    new RegExp(`("${escaped}"\\s*:\\s*")([^"]*)(")`, "g"),
    (_, pre, value, post) => {
      if (!value || value === "null" || value === "REDACTED" || value.startsWith("test-")) {
        return `${pre}${value}${post}`;
      }
      return `${pre}REDACTED${post}`;
    },
  );
  text = text.replace(
    new RegExp(`(\\\\"${escaped}\\\\"\\s*:\\s*\\\\")([^"\\\\]*)(\\\\")`, "g"),
    (_, pre, value, post) => {
      if (!value || value === "null" || value === "REDACTED" || value.startsWith("test-")) {
        return `${pre}${value}${post}`;
      }
      return `${pre}REDACTED${post}`;
    },
  );
  // YAML / header 形态
  text = text.replace(
    new RegExp(`(^\\s*${escaped}\\s*:\\s*)(\\S.*)$`, "gm"),
    (_, pre, value) => {
      const trimmed = value.trim();
      if (!trimmed || trimmed === "null" || trimmed === "REDACTED" || trimmed.startsWith("test-")) {
        return `${pre}${value}`;
      }
      return `${pre}REDACTED`;
    },
  );
}

for (const key of ID_KEYS) {
  const escaped = escapeRe(key);
  text = text.replace(
    new RegExp(`("${escaped}"\\s*:\\s*")([^"]*)(")`, "g"),
    (_, pre, value, post) => {
      if (!value || value === "REDACTED_ID") return `${pre}${value}${post}`;
      return `${pre}REDACTED_ID${post}`;
    },
  );
  text = text.replace(
    new RegExp(`(\\\\"${escaped}\\\\"\\s*:\\s*\\\\")([^"\\\\]*)(\\\\")`, "g"),
    (_, pre, value, post) => {
      if (!value || value === "REDACTED_ID") return `${pre}${value}${post}`;
      return `${pre}REDACTED_ID${post}`;
    },
  );
}

text = text.replace(/(Bearer\s+)([A-Za-z0-9._~+/-]{8,}=*)/g, (_, pre, token) => {
  if (token === "REDACTED" || token.startsWith("test-")) return `${pre}${token}`;
  return `${pre}REDACTED`;
});
text = text.replace(/(Cookie\s*:\s*)(.+)$/gim, (_, pre) => `${pre}REDACTED`);
text = text.replace(/(Set-Cookie\s*:\s*)(.+)$/gim, (_, pre) => `${pre}REDACTED`);
text = text.replace(/eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}(?:\.[A-Za-z0-9_-]*)?/g, "REDACTED_JWT");
text = text.replace(/\b(?:sk|ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9_]{8,}\b/g, "REDACTED_TOKEN");
text = text.replace(/\bgithub_pat_[A-Za-z0-9_]{8,}\b/g, "REDACTED_TOKEN");
text = text.replace(/\bxox[baprs]-[A-Za-z0-9-]{8,}\b/g, "REDACTED_TOKEN");
text = text.replace(/[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g, "redacted@example.invalid");
text = text.replace(/(?<!\d)1[3-9]\d{9}(?!\d)/g, "13800000000");
text = text.replace(
  /\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b/g,
  "00000000-0000-4000-8000-000000000000",
);
text = text.replace(/\b[0-9a-fA-F]{32,}\b/g, "REDACTED_HEX");

const violations = [];
const lower = text.toLowerCase();
for (const needle of [
  "eyj",
  "ghp_",
  "github_pat_",
  "xoxb-",
  "xoxp-",
  "sessionid=",
  "sid_tt=",
  "ttwid=",
  "uid_tt=",
  "set-cookie",
]) {
  if (lower.includes(needle)) violations.push(`仍含敏感模式 ${needle}`);
}
for (const match of text.matchAll(/Bearer\s+(\S+)/g)) {
  const token = match[1].replace(/["',}]/g, "");
  if (token !== "REDACTED" && !token.startsWith("test-")) {
    violations.push(`仍含 Bearer 令牌 ${token.slice(0, 8)}…`);
  }
}
for (const match of text.matchAll(/[A-Za-z0-9._%+-]+@([A-Za-z0-9.-]+\.[A-Za-z]{2,})/g)) {
  const domain = match[1];
  if (!domain.endsWith("example.invalid") && !domain.endsWith("example.com")) {
    violations.push(`仍含邮箱 ${match[0]}`);
  }
}
if (violations.length > 0) {
  console.error(`[sanitize-fixture] 脱敏后仍有风险：\n- ${violations.join("\n- ")}`);
  process.exit(1);
}

writeFileSync(output, text);
console.log(`[sanitize-fixture] 已写入 ${output}（${text.length} 字符）`);
