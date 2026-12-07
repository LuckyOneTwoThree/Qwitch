import { t, type MessageKey, type ResolvedLocale } from "../i18n";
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
export function formatLogMessage(log: ActionLogItem, locale: ResolvedLocale): string {
  const key = log.messageKey;
  if (!key) return log.messageSanitized;

  const vars = parseParams(log.messageParams);
  const rendered = t(key as MessageKey, vars, locale);
  // t() 对未登记的键会回显键名，用它当「未命中」哨兵
  return rendered === key ? log.messageSanitized : rendered;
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
