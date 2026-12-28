// 协议样本脱敏校验的唯一真相源：录制脚本与审计脚本共用同一套敏感模式。
const SENSITIVE_NEEDLES = [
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
];

export const SENSITIVE_KEYS = [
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

const TOKEN_PREFIX_RE = /\b(?:sk|ghp|gho|ghu|ghs|ghr)[_-][A-Za-z0-9_-]{8,}\b/g;
const BEARER_RE = /Bearer\s+(\S+)/g;
const EMAIL_RE = /[A-Za-z0-9._%+-]+@([A-Za-z0-9.-]+\.[A-Za-z]{2,})/g;
const PHONE_RE = /(?<!\d)1[3-9]\d{9}(?!\d)/g;

function escapeRe(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

export function findSensitiveViolations(text) {
  const violations = [];
  // 允许脱敏后的占位头 `Set-Cookie: REDACTED`，其余任何出现仍视为未脱敏泄露。
  const lower = text.toLowerCase().replace(/set-cookie\s*:\s*redacted\b/g, "");
  for (const needle of SENSITIVE_NEEDLES) {
    if (lower.includes(needle)) {
      violations.push(`疑似含敏感信息（${needle}）`);
    }
  }
  for (const match of text.matchAll(TOKEN_PREFIX_RE)) {
    violations.push(`疑似含令牌前缀 ${match[0].slice(0, 8)}…`);
  }
  for (const match of text.matchAll(BEARER_RE)) {
    const token = match[1].replace(/["',}]/g, "");
    if (token !== "REDACTED" && !token.startsWith("test-")) {
      violations.push("疑似含 Bearer 令牌");
    }
  }
  for (const key of SENSITIVE_KEYS) {
    const re = new RegExp(`"${escapeRe(key)}"\\s*:\\s*"([^"]*)"`, "g");
    for (const match of text.matchAll(re)) {
      const value = match[1];
      if (
        value &&
        value !== "null" &&
        value !== "REDACTED" &&
        !value.startsWith("test-") &&
        !value.startsWith("***")
      ) {
        violations.push(`疑似含明文凭据（${key}）`);
      }
    }
  }
  for (const match of text.matchAll(EMAIL_RE)) {
    const domain = match[1];
    if (!domain.endsWith("example.invalid") && !domain.endsWith("example.com")) {
      violations.push("疑似含真实邮箱");
    }
  }
  for (const _match of text.matchAll(PHONE_RE)) {
    violations.push("疑似含手机号");
  }
  return violations;
}
