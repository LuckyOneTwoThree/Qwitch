import { t } from "../i18n";
import { isApiProviderToolId } from "../types/apiProvider";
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

/** 与后端 `plan_thinking` 一致：这些工具能直接表达 reasoning_effort / 思考开关 */
const EFFORT_THINKING_TOOLS = new Set([
  "workbuddy",
  "lobsterai",
  "qoder_cn",
  "codearts",
  "minimax_code_cn",
]);

export type ThinkingEffortLevel = "low" | "medium" | "high" | "xhigh";

/** 把上游原始档位映射为后端统一的低/中/高/极高；无档位时按工具静态能力兜底 */
export function resolveThinkingLevels(
  toolId: string,
  rawLevels?: string[]
): ThinkingEffortLevel[] {
  if (rawLevels?.length) {
    const set = new Set(rawLevels.map((level) => level.trim().toLowerCase()));
    const out: ThinkingEffortLevel[] = [];
    if (set.has("light") || set.has("low")) out.push("low");
    if (set.has("medium")) out.push("medium");
    if (set.has("high")) out.push("high");
    if (set.has("xhigh") || set.has("x_high") || set.has("extra_high")) {
      out.push("xhigh");
    } else if (toolId === "doubaowork" && set.has("max")) {
      // 豆包 max 档统一按 xhigh 请求，后端 doubao_effort 会选最接近的一档
      out.push("xhigh");
    }
    return out;
  }
  if (EFFORT_THINKING_TOOLS.has(toolId) || isApiProviderToolId(toolId)) {
    return ["low", "medium", "high", "xhigh"];
  }
  return [];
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
