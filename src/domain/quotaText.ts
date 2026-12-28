import { formatNumber, type MessageKey } from "../i18n";
import { localizeBackendError } from "../i18n/backendErrors";

type Translate = (key: MessageKey, vars?: Record<string, string | number>) => string;

/** 后端旧池成员只有 quotaText；按已知格式解析并渲染，结构化 key 优先。 */
export function localizedQuotaText(
  item: { quotaText: string; quotaTextKey?: string; quotaTextParams?: Record<string, string> },
  t: Translate
): string {
  if (item.quotaTextKey) {
    return t(item.quotaTextKey as MessageKey, item.quotaTextParams ?? {});
  }
  const text = item.quotaText.trim();
  const localized = localizeBackendError(text);
  if (localized !== text) return localized;
  if (text === "API 密钥") return t("pool.quota.apiKey");
  if (text === "尚未刷新额度") return t("pool.quota.notRefreshed");

  const remaining = text.match(/^剩余\s+(.+?)\s+(.+)$/);
  if (remaining) {
    return t("pool.quota.remaining", {
      remaining: remaining[1],
      unit: localizedQuotaUnit(remaining[2], t),
    });
  }
  const used = text.match(/^(.+?)\s*\/\s*(.+?)\s+(.+)$/);
  if (used) {
    return t("pool.quota.used", {
      remaining: used[1],
      total: used[2],
      unit: localizedQuotaUnit(used[3], t),
    });
  }
  return item.quotaText;
}

export function localizedQuotaUnit(unit: string, t: Translate): string {
  switch (unit.trim().toLowerCase()) {
    case "积分":
    case "credits":
    case "credit":
    case "pts":
    case "points":
      return t("pool.unit.credits");
    case "次":
    case "req":
    case "requests":
    case "uses":
      return t("pool.unit.uses");
    case "额度":
    case "quota":
      return t("pool.unit.quota");
    default:
      return unit;
  }
}

export function formatCompactQuota(value: number): string {
  const rounded = Math.round(value * 100) / 100;
  return formatNumber(rounded, { maximumFractionDigits: 2 });
}
