import { t } from "../i18n";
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

export function formatModelSpec(opt: ModelSpecInput): string | null {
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
        ? t("model.spec.tierContextOutput", { labels: ctxLabels, out })
        : t("model.spec.tierContext", { labels: ctxLabels });
    }
  }

  const ctx = formatTokenCount(opt.contextWindow);
  if (!ctx) return null;
  return out
    ? t("model.spec.contextOutput", { ctx, out })
    : t("model.spec.context", { ctx });
}

export function formatModelSpecTitle(opt: ModelSpecInput): string | undefined {
  const spec = formatModelSpec(opt);
  if (!spec) return undefined;

  const tiers = opt.contextWindowTiers;
  if (tiers && tiers.length > 1) {
    const tierDesc = tiers
      .map((t) => `${t.label} ${formatTokenCount(t.tokens) ?? t.tokens}`)
      .join(" / ");
    const active = formatTokenCount(opt.contextWindow);
    const activeNote = active ? t("model.spec.activeTier", { active }) : "";
    return t("model.spec.tierTitle", { desc: tierDesc, note: activeNote });
  }

  if (opt.contextSource === "meta") {
    return `${spec}${t("model.spec.sourceMeta")}`;
  }
  if (opt.contextSource === "live") {
    return `${spec}${t("model.spec.sourceLive")}`;
  }
  if (opt.contextSource === "manual") {
    return `${spec}${t("model.spec.sourceManual")}`;
  }
  if (opt.contextSource === "preset") {
    return `${spec}${t("model.spec.sourcePreset")}`;
  }
  return spec;
}
