import { t, type MessageKey, type ResolvedLocale } from "./index";
import { getResolvedLocale } from "./index";
import { unifiedErrorText } from "./unifiedErrors";

/**
 * 后端错误码协议（Rust → 前端单向透传，无需改动 IPC 签名）。
 *
 * 约定：
 *   `ERR_<CODE>`            —— 无附加上下文
 *   `ERR_<CODE>|<detail>`   —— `|` 之后是技术细节（路径、IO 错误、字段实际值）
 *
 * 渲染规则：
 *   1. 已登记 `err.<code>` → 用当前语种词典渲染，`{detail}` 交给模板；
 *   2. 未登记（旧后端 / 第三方插件自造文案）→ 原样返回，绝不显示裸码；
 *   3. 不带 `ERR_` 前缀 → 原样返回（兼容改造前的中文串）。
 *
 * 之所以用 `|` 而不是改造 `Err(String)`：Rust 侧 100+ 调用点共用该签名，
 * 改签名会牵连全仓；而错误码只是「字符串内容」的约定，可灰度、可回滚。
 */
const CODE_PREFIX = "ERR_";
const UNIFIED_PREFIX = "ERR_UNIFIED_";
const DETAIL_TOKEN = "{detail}";

// 嵌套码的 detail 在下一个 `ERR_` 码前结束：组合消息可能把多个码首尾相接
// （如 `ERR_LOBSTERAI_CLAIM_WITH_DAY|ERR_LOBSTERAI_CLAIM_SUCCESS|5ERR_LOBSTERAI_CLAIM_DAY|3/30`），
// 否则整段会被当成一个码，后面的语义码全部丢失。
const NESTED_CODE = /ERR_[A-Z][A-Z0-9_]*(?:\|(?:(?!ERR_[A-Z])[^|])+)?/g;

/** 组合消息里可能再嵌一个 `ERR_*`（如切号失败原因），递归渲染到第 3 层为止。 */
function resolveNestedDetail(detail: string, depth: number, locale: ResolvedLocale): string {
  if (!detail || depth >= 3) return detail;
  return detail.replace(NESTED_CODE, (token) => localizeBackendError(token, depth + 1, locale));
}

const EMBEDDED_CODE_START = /ERR_[A-Z][A-Z0-9_]*/;

/**
 * 本地化「前缀 + ERR 码」的组合串（如日志行的 `账号 (uid) ERR_...`）：
 * 整串本身是已登记错误码时按常规渲染；否则从第一个 `ERR_` 码起交给
 * `localizeBackendError`（它会把 `|` 之后的嵌套码一并本地化），保留前缀原文。
 * 未命中任何码时原样返回。
 */
export function localizeEmbeddedBackendError(
  rawInput: unknown,
  locale?: ResolvedLocale
): string {
  const raw = normalizeBackendErrorInput(rawInput);
  if (!raw) return raw;
  const direct = localizeBackendError(raw, 0, locale);
  if (direct !== raw) return direct;
  const match = EMBEDDED_CODE_START.exec(raw);
  if (!match) return raw;
  const tail = raw.slice(match.index);
  const localized = localizeBackendError(tail, 0, locale);
  if (localized === tail) return raw;
  return `${raw.slice(0, match.index)}${localized}`;
}

function normalizeBackendErrorInput(raw: unknown): string {
  if (raw instanceof Error) return raw.message;
  if (typeof raw === "string") {
    if (raw.startsWith("Error: ERR_")) return raw.slice("Error: ".length);
    return raw;
  }
  if (raw == null) return "";
  return String(raw);
}

export function localizeBackendError(
  rawInput: unknown,
  depth = 0,
  locale?: ResolvedLocale
): string {
  const raw = normalizeBackendErrorInput(rawInput);
  if (!raw) return raw;

  const sep = raw.indexOf("|");
  const code = sep < 0 ? raw : raw.slice(0, sep);
  if (!code.startsWith(CODE_PREFIX)) return raw;

  const rawDetail = sep < 0 ? "" : raw.slice(sep + 1).trim();
  const activeLocale = locale ?? getResolvedLocale();
  const key = `err.${code.slice(CODE_PREFIX.length).toLowerCase()}` as MessageKey;

  // `ERR_UNIFIED_<CODE>` 走独立码表：模板自包含，不拼接后端原文（原文是中文，
  // 拼进英文句子就是残留）。原文仍保留在自检日志里，供排障使用。
  // 但若 detail 本身是一个已登记的 `ERR_*` 业务码（例如 `ERR_CLAUDE_SUB_NOT_SIGNED_IN`），
  // 优先渲染更具体的业务提示，避免被泛化的统一错误码吞掉指引。
  if (code.startsWith(UNIFIED_PREFIX)) {
    if (rawDetail.startsWith(CODE_PREFIX) && !rawDetail.startsWith(UNIFIED_PREFIX)) {
      const specific = localizeBackendError(rawDetail, depth + 1, activeLocale);
      if (specific !== rawDetail) return specific;
    }
    const unified = unifiedErrorText(code.slice(UNIFIED_PREFIX.length), activeLocale);
    return unified ?? raw;
  }

  const detail = resolveNestedDetail(rawDetail, depth, activeLocale);
  const template = t(key, undefined, activeLocale);
  // t() 对未登记的键会回显键名，用它当「未命中」哨兵
  if (template === key) return raw;

  if (template.includes(DETAIL_TOKEN)) {
    return t(key, { detail }, activeLocale);
  }
  // 模板没留占位符但后端给了细节时，附在末尾而不是丢掉，方便排障
  return detail ? `${template}: ${detail}` : template;
}
