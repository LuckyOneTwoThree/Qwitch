import { t, type MessageKey, type ResolvedLocale } from "../i18n";
import type { ContextWindowTier } from "../types/pool";

/**
 * 模型规格的展示格式化。
 *
 * `contextWindow` / `maxOutputTokens` 来自上游实时探测或内嵌的 models.dev 快照，
 * 缺失时一律返回 null（不显示），绝不用"猜"的数字填充。
 */
export function formatTokenCount(tokens?: number | null): string | null {
  if (!tokens || tokens <= 0) return null;
  if (tokens >= 1_000_000) {
    // 1M / 2M 这种整数最好读；1.5M 这类四舍五入到 M 级也足够表达量级
    return `${Math.round(tokens / 1_000_000)}M`;
  }
  if (tokens % 1000 === 0) {
    return `${tokens / 1000}K`;
  }
  if (tokens % 1024 === 0) {
    return `${tokens / 1024}K`;
  }
  return `${Math.round(tokens / 1000)}K`;
}

/** 拆分模型 ID 末尾的上下文档位后缀（目前仅识别 `@max`，如 `"qwen4-max@max"` -> `{ baseId: "qwen4-max", tierKey: "max" }`）。 */
export function splitModelTierId(id: string): { baseId: string; tierKey: string | null } {
  const trimmed = id.trim();
  const atIdx = trimmed.lastIndexOf("@");
  if (atIdx > 0 && atIdx < trimmed.length - 1) {
    const suffix = trimmed.slice(atIdx + 1);
    if (suffix.toLowerCase() === "max") {
      return {
        baseId: trimmed.slice(0, atIdx),
        tierKey: suffix,
      };
    }
  }
  return { baseId: trimmed, tierKey: null };
}

/** 仅当模型存在至少两个不同格式化上下文档位时返回 true，过滤 dev == max 同值伪多档。 */
export function hasDistinctContextTiers(opt: ModelSpecInput): boolean {
  const tiers = opt.contextWindowTiers;
  if (!tiers || tiers.length < 2) return false;
  const distinct = new Set<string>();
  for (const tier of tiers) {
    const label = formatTokenCount(tier.tokens);
    if (label) {
      distinct.add(label);
      if (distinct.size >= 2) return true;
    }
  }
  return false;
}

export interface ModelSpecInput {
  contextWindow?: number;
  maxOutputTokens?: number;
  contextWindowTiers?: ContextWindowTier[];
  contextSource?: string;
}

function getEffectiveMaxContext(opt: ModelSpecInput): number | undefined {
  const tiers = opt.contextWindowTiers;
  if (tiers && tiers.length > 1) {
    return tiers.reduce((max, t) => (t.tokens > max ? t.tokens : max), 0);
  }
  return opt.contextWindow;
}

export function formatModelSpec(
  opt: ModelSpecInput,
  locale?: ResolvedLocale
): string | null {
  const tiers = opt.contextWindowTiers;
  const maxCtx = getEffectiveMaxContext(opt);
  const out =
    opt.maxOutputTokens && (!maxCtx || opt.maxOutputTokens <= maxCtx)
      ? formatTokenCount(opt.maxOutputTokens)
      : null;

  if (tiers && tiers.length > 1) {
    const labels: string[] = [];
    for (const tier of tiers) {
      const formatted = formatTokenCount(tier.tokens);
      if (formatted && !labels.includes(formatted)) {
        labels.push(formatted);
      }
    }
    if (labels.length > 0) {
      const ctxLabels = labels.join(" / ");
      return out
        ? t("model.spec.tierContextOutput", { labels: ctxLabels, out }, locale)
        : t("model.spec.tierContext", { labels: ctxLabels }, locale);
    }
  }

  const ctx = formatTokenCount(opt.contextWindow);
  if (!ctx) return null;
  return out
    ? t("model.spec.contextOutput", { ctx, out }, locale)
    : t("model.spec.context", { ctx }, locale);
}

/**
 * 上下文档位标签：优先按上游档位 key 查词典（`model.tierLabel.<key>`），
 * 未登记时回落 `label`——历史行里它可能是后端写死的中文。
 */
function contextTierLabel(tier: ContextWindowTier, locale?: ResolvedLocale): string {
  const key = `model.tierLabel.${tier.key}` as MessageKey;
  const rendered = t(key, undefined, locale);
  return rendered === key ? tier.label : rendered;
}

export function formatModelSpecTitle(
  opt: ModelSpecInput,
  locale?: ResolvedLocale
): string | undefined {
  const spec = formatModelSpec(opt, locale);
  if (!spec) return undefined;

  const tiers = opt.contextWindowTiers;
  if (tiers && tiers.length > 1) {
    const tierDesc = tiers
      .map(
        (tier) => `${contextTierLabel(tier, locale)} ${formatTokenCount(tier.tokens) ?? tier.tokens}`
      )
      .join(" / ");
    const active = formatTokenCount(opt.contextWindow);
    const activeNote = active ? t("model.spec.activeTier", { active }, locale) : "";
    return t("model.spec.tierTitle", { desc: tierDesc, note: activeNote }, locale);
  }

  if (opt.contextSource === "meta") {
    return `${spec}${t("model.spec.sourceMeta", undefined, locale)}`;
  }
  if (opt.contextSource === "live") {
    return `${spec}${t("model.spec.sourceLive", undefined, locale)}`;
  }
  if (opt.contextSource === "manual") {
    return `${spec}${t("model.spec.sourceManual", undefined, locale)}`;
  }
  if (opt.contextSource === "preset") {
    return `${spec}${t("model.spec.sourcePreset", undefined, locale)}`;
  }
  return spec;
}
