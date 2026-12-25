#!/usr/bin/env node
/**
 * 把真机录制的原始上游响应脱敏成可提交的协议样本。
 *
 * 用法：node scripts/sanitize-fixture.mjs <input> <output>
 *
 * 只做文本级替换，不解析协议结构：替换后仍保留原始 SSE/JSON 形状，便于回放。
 * 标识类字段使用「按原值稳定映射」的伪名，保留数字/ UUID 格式且不同原值映射到
 * 不同伪名，避免把豆包等按 block_id / parent_id 关联的协议样本改坏。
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
  "api-key",
  "x-api-key",
  "x-goog-api-key",
  "OPENAI_API_KEY",
  "openaiApiKey",
  "openai_api_key",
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
  "parent_id",
  "last_section_id",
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

function fnv1a(str, seed) {
  let h = seed >>> 0;
  for (let i = 0; i < str.length; i += 1) {
    h ^= str.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return h >>> 0;
}

function hash64(str) {
  const a = fnv1a(str, 0x811c9dc5);
  const b = fnv1a(str, 0x9e3779b9);
  return (BigInt(a) << 32n) | BigInt(b);
}

const idMap = new Map();
const usedIds = new Set();

function pseudonymForId(original) {
  if (!original || original === "null" || original.startsWith("REDACTED_")) {
    return original;
  }
  if (idMap.has(original)) return idMap.get(original);

  let candidate;
  if (/^\d+$/.test(original)) {
    let out = "";
    let counter = 0;
    while (out.length < original.length) {
      let h = hash64(`id|${original}|${counter}`);
      counter += 1;
      for (let i = 0; i < 16 && out.length < original.length; i += 1) {
        out += String(Number(h % 10n));
        h /= 10n;
      }
    }
    if (original.length > 1 && out[0] === "0") {
      out = `1${out.slice(1)}`;
    }
    if (out === original) {
      const last = (Number(out[out.length - 1]) + 1) % 10;
      out = `${out.slice(0, -1)}${last}`;
      if (out === original) {
        out = `${out.slice(0, -1)}${(last + 1) % 10}`;
      }
    }
    candidate = out;
  } else {
    let counter = 0;
    do {
      const hash = hash64(`id|${original}|${counter}`).toString(16).padStart(16, "0");
      candidate = `REDACTED_${hash.slice(0, 12)}`;
      counter += 1;
    } while (usedIds.has(candidate));
  }
  idMap.set(original, candidate);
  usedIds.add(candidate);
  return candidate;
}

const uuidMap = new Map();
const usedUuids = new Set();

function pseudonymForUuid(original) {
  if (original === "00000000-0000-4000-8000-000000000000") return original;
  if (uuidMap.has(original)) return uuidMap.get(original);
  let candidate;
  let counter = 0;
  do {
    const a = hash64(`uuid|${original}|${counter}`).toString(16).padStart(16, "0");
    const b = hash64(`uuid2|${original}|${counter}`).toString(16).padStart(16, "0");
    const raw = `${a}${b}`.slice(0, 32).split("");
    raw[12] = "4";
    raw[16] = "8";
    candidate = `${raw.slice(0, 8).join("")}-${raw.slice(8, 12).join("")}-${raw
      .slice(12, 16)
      .join("")}-${raw.slice(16, 20).join("")}-${raw.slice(20, 32).join("")}`;
    counter += 1;
  } while (usedUuids.has(candidate) || candidate === original);
  uuidMap.set(original, candidate);
  usedUuids.add(candidate);
  return candidate;
}

const hexMap = new Map();
const usedHex = new Set();

function pseudonymForHex(original) {
  if (hexMap.has(original)) return hexMap.get(original);
  let out = "";
  let counter = 0;
  while (out.length < original.length) {
    out += hash64(`hex|${original}|${counter}`).toString(16).padStart(16, "0");
    counter += 1;
  }
  out = out.slice(0, original.length);
  if (out.toLowerCase() === original.toLowerCase()) {
    out = `${out.slice(0, -1)}${out.endsWith("0") ? "1" : "0"}`;
  }
  let candidate = out;
  let suffix = 0;
  while (usedHex.has(candidate)) {
    suffix += 1;
    candidate = `${out.slice(0, -4)}${suffix.toString(16).padStart(4, "0").slice(-4)}`;
  }
  hexMap.set(original, candidate);
  usedHex.add(candidate);
  return candidate;
}

function replaceKeyValues(keys, transform) {
  for (const key of keys) {
    const escaped = escapeRe(key);
    // JSON 形态（含被转义进字符串里的 JSON）
    text = text.replace(
      new RegExp(`("${escaped}"\\s*:\\s*")([^"]*)(")`, "g"),
      (_, pre, value, post) => `${pre}${transform(value)}${post}`,
    );
    text = text.replace(
      new RegExp(`(\\\\"${escaped}\\\\"\\s*:\\s*\\\\")([^"\\\\]*)(\\\\")`, "g"),
      (_, pre, value, post) => `${pre}${transform(value)}${post}`,
    );
    // YAML / header 形态
    text = text.replace(
      new RegExp(`(^\\s*${escaped}\\s*:\\s*)(\\S.*)$`, "gm"),
      (_, pre, value) => `${pre}${transform(value.trim())}`,
    );
  }
}

replaceKeyValues(SENSITIVE_KEYS, (value) => {
  if (!value || value === "null" || value === "REDACTED" || value.startsWith("test-")) {
    return value;
  }
  return "REDACTED";
});
replaceKeyValues(ID_KEYS, pseudonymForId);

text = text.replace(/(Bearer\s+)([A-Za-z0-9._~+/-]{8,}=*)/g, (_, pre, token) => {
  if (token === "REDACTED" || token.startsWith("test-")) return `${pre}${token}`;
  return `${pre}REDACTED`;
});
text = text.replace(/(Cookie\s*:\s*)(.+)$/gim, (_, pre) => `${pre}REDACTED`);
text = text.replace(/(Set-Cookie\s*:\s*)(.+)$/gim, (_, pre) => `${pre}REDACTED`);
text = text.replace(/eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}(?:\.[A-Za-z0-9_-]*)?/g, "REDACTED_JWT");
text = text.replace(/\b(?:sk|ghp|gho|ghu|ghs|ghr)[_-][A-Za-z0-9_-]{8,}\b/g, "REDACTED_TOKEN");
text = text.replace(/\bgithub_pat_[A-Za-z0-9_]{8,}\b/g, "REDACTED_TOKEN");
text = text.replace(/\bxox[baprs]-[A-Za-z0-9-]{8,}\b/g, "REDACTED_TOKEN");
text = text.replace(/[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g, "redacted@example.invalid");
text = text.replace(/(?<!\d)1[3-9]\d{9}(?!\d)/g, "00000000000");
text = text.replace(
  /\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b/g,
  (match) => pseudonymForUuid(match),
);
text = text.replace(/\b[0-9a-fA-F]{32,}\b/g, (match) => pseudonymForHex(match));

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
for (const match of text.matchAll(/\b(?:sk|ghp|gho|ghu|ghs|ghr)[_-][A-Za-z0-9_-]{8,}\b/g)) {
  violations.push(`仍含令牌前缀 ${match[0].slice(0, 8)}…`);
}
for (const match of text.matchAll(/Bearer\s+(\S+)/g)) {
  const token = match[1].replace(/["',}]/g, "");
  if (token !== "REDACTED" && !token.startsWith("test-")) {
    violations.push(`仍含 Bearer 令牌 ${token.slice(0, 8)}…`);
  }
}
for (const key of SENSITIVE_KEYS) {
  const escaped = escapeRe(key);
  for (const match of text.matchAll(new RegExp(`"${escaped}"\\s*:\\s*"([^"]*)"`, "g"))) {
    const value = match[1];
    if (
      value &&
      value !== "null" &&
      value !== "REDACTED" &&
      !value.startsWith("test-") &&
      !value.startsWith("***")
    ) {
      violations.push(`仍含明文凭据字段 ${key}`);
    }
  }
}
for (const match of text.matchAll(/[A-Za-z0-9._%+-]+@([A-Za-z0-9.-]+\.[A-Za-z]{2,})/g)) {
  const domain = match[1];
  if (!domain.endsWith("example.invalid") && !domain.endsWith("example.com")) {
    violations.push(`仍含邮箱 ${match[0]}`);
  }
}
for (const match of text.matchAll(/(?<!\d)1[3-9]\d{9}(?!\d)/g)) {
  violations.push(`仍含手机号 ${match[0]}`);
}
if (violations.length > 0) {
  console.error(`[sanitize-fixture] 脱敏后仍有风险：\n- ${violations.join("\n- ")}`);
  process.exit(1);
}

writeFileSync(output, text);
console.log(`[sanitize-fixture] 已写入 ${output}（${text.length} 字符）`);
