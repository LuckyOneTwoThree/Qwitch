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
      const ctxPart = `${labels.join(" / ")} 上下文`;
      return out ? `${ctxPart} · 输出 ${out}` : ctxPart;
    }
  }

  const ctx = formatTokenCount(opt.contextWindow);
  if (!ctx) return null;
  return out ? `${ctx} 上下文 · 输出 ${out}` : `${ctx} 上下文`;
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
    const activeNote = active ? `（当前网关默认走 ${active} 档）` : "";
    return `分档上下文：${tierDesc}${activeNote}`;
  }

  if (opt.contextSource === "meta") {
    return `${spec}（models.dev 理论上限，未从上游探测到订阅实测限额）`;
  }
  if (opt.contextSource === "live") {
    return `${spec}（上游实时探测）`;
  }
  if (opt.contextSource === "manual") {
    return `${spec}（手工配置）`;
  }
  if (opt.contextSource === "preset") {
    return `${spec}（内置预设）`;
  }
  return spec;
}
