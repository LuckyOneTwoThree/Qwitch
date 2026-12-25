import { t, type MessageKey, type ResolvedLocale } from "../i18n";
import { localizeBackendError, localizeEmbeddedBackendError } from "../i18n/backendErrors";
import { unifiedErrorLabel } from "../i18n/unifiedErrors";
import type { ActionLogItem } from "../types/qwitch";

/**
 * 审计日志正文的多语渲染。
 *
 * 存储层同时保存两样东西：
 * - `messageSanitized`：写入时已渲染好的中文成品串（历史行只有这一份，且保证 SQL 检索可用）
 * - `messageKey` + `messageParams`：结构化渲染键与参数（新行才有）
 *
 * 规则：有键且词典命中 → 按当前语种渲染；否则一律回落原文。
 * 回落是这套方案能渐进落地的关键——未迁移的写入点、历史数据、第三方自造文案都不会变成空白或裸键。
 */
const FAILED_KEY = "log.msg.operationFailed";

export function formatLogMessage(log: ActionLogItem, locale: ResolvedLocale): string {
  // 失败行特例：后端原文是 adapter 产出的中文，只有中文读者能完整利用。
  // 中文界面直接给原文（信息最全，排障友好）；其他语种用「动作 + 错误码摘要」，
  // 原文仍保留在行的 title 属性里可查。
  if (log.messageKey === FAILED_KEY) {
    if (locale === "zh-CN" || locale === "zh-TW") {
      return localizeBackendError(log.messageSanitized, 0, locale);
    }
    const label = parseParams(log.messageParams)?.label;
    if (!label) return localizeBackendError(log.messageSanitized, 0, locale);
    const summary = t(FAILED_KEY as MessageKey, { label }, locale);
    return log.errorCode ? `${summary} · ${unifiedErrorLabel(log.errorCode, locale)}` : summary;
  }

  const key = log.messageKey;
  if (!key) return localizeEmbeddedBackendError(log.messageSanitized, locale);

  const vars = parseParams(log.messageParams);
  if (vars && !resolveSlugs(vars, locale)) {
    return localizeEmbeddedBackendError(log.messageSanitized, locale);
  }
  const rendered = t(key as MessageKey, vars, locale);
  // t() 对未登记的键会回显键名，用它当「未命中」哨兵
  return rendered === key ? localizeEmbeddedBackendError(log.messageSanitized, locale) : rendered;
}

/**
 * 后端参数里有三类语言无关 slug，渲染前查词典换成当前语种词汇：
 * - `unit`（领取数量单位）→ `log.unit.<slug>`
 * - `status`（账号状态）→ `log.status.<slug>`
 * - `capability`（插件能力）→ `log.cap.<slug>`
 * 返回 false 表示存在未登记的 slug——整行回落原文，绝不把裸 slug 或裸键拼进句子。
 */
const SLUG_VARS: Array<[keyof Record<string, string>, string]> = [
  ["unit", "log.unit."],
  ["status", "log.status."],
  ["capability", "log.cap."],
];

function resolveSlugs(vars: Record<string, string>, locale: ResolvedLocale): boolean {
  for (const [name, prefix] of SLUG_VARS) {
    const slug = vars[name];
    if (!slug) continue;
    const key = `${prefix}${slug}` as MessageKey;
    const rendered = t(key, {}, locale);
    if (rendered === key) return false;
    vars[name] = rendered;
  }
  return true;
}

function parseParams(raw?: string): Record<string, string> | undefined {
  if (!raw) return undefined;
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return undefined;
    const out: Record<string, string> = {};
    for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
      out[key] = value == null ? "" : String(value);
    }
    return out;
  } catch {
    return undefined;
  }
}
