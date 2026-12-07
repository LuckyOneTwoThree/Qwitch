import type { ResolvedLocale } from "./index";

/**
 * 统一错误码的本地化文案（`ERR_UNIFIED_<CODE>|<后端原文>`）。
 *
 * 为什么不用 `err.*` 词典：这 10 个码的模板**有意不包含后端原文**——
 * 原文是 adapter 侧的中文，塞进英文句子就是中文残留。所以这里用自包含句子，
 * 原文只保留在日志/工具提示里，不走 i18n 的占位符一致性校验。
 *
 * 码的来源：`UnifiedErrorCode` 的 serde 表示为 SCREAMING_SNAKE_CASE，
 * Rust 侧 `Display` 与之保持一致（有单测守护），前端按同一套码取文案。
 */
const UNIFIED_TEXT: Record<string, Record<ResolvedLocale, string>> = {
  AUTH_EXPIRED: {
    "zh-CN": "登录态已失效，需要重新授权",
    "zh-TW": "登入狀態已失效，需要重新授權",
    en: "Your session expired; sign in again",
  },
  RISK_TRIGGERED: {
    "zh-CN": "触发了上游风控拦截",
    "zh-TW": "觸發了上游風控攔截",
    en: "Blocked by upstream risk control",
  },
  RATE_LIMITED: {
    "zh-CN": "请求过于频繁，已被限流",
    "zh-TW": "請求過於頻繁，已被限流",
    en: "Rate limited by the upstream service",
  },
  DEVICE_DAILY_LIMIT_REACHED: {
    "zh-CN": "该设备今天的领取额度已用尽",
    "zh-TW": "該裝置今天的領取額度已用盡",
    en: "This device has used up today's allowance",
  },
  NETWORK_ERROR: {
    "zh-CN": "网络请求失败，请检查网络或代理",
    "zh-TW": "網路請求失敗，請檢查網路或代理",
    en: "Network request failed; check your connection or proxy",
  },
  CLIENT_RUNNING: {
    "zh-CN": "桌面客户端正在运行，请先关闭",
    "zh-TW": "桌面用戶端正在執行，請先關閉",
    en: "The desktop client is running; close it first",
  },
  CLIENT_NOT_FOUND: {
    "zh-CN": "未找到对应的桌面客户端",
    "zh-TW": "找不到對應的桌面用戶端",
    en: "The desktop client was not found",
  },
  UNSUPPORTED_CAPABILITY: {
    "zh-CN": "该工具不支持此操作",
    "zh-TW": "該工具不支援此操作",
    en: "This tool does not support that operation",
  },
  INVALID_CREDENTIAL: {
    "zh-CN": "凭据无效或格式不符",
    "zh-TW": "憑證無效或格式不符",
    en: "The credential is invalid or malformed",
  },
  INTERNAL_ERROR: {
    "zh-CN": "内部错误，请重试或查看日志",
    "zh-TW": "內部錯誤，請重試或查看日誌",
    en: "Internal error; retry or check the logs",
  },
};

/** 取统一错误码的句子；未登记返回 null，由调用方回落原文。 */
export function unifiedErrorText(code: string, locale: ResolvedLocale): string | null {
  const entry = UNIFIED_TEXT[code.trim().toUpperCase()];
  return entry ? entry[locale] : null;
}

/** 日志行用的短标签（比整句更紧凑）；未登记时回落原始码。 */
export function unifiedErrorLabel(code: string, locale: ResolvedLocale): string {
  return unifiedErrorText(code, locale) ?? code;
}
