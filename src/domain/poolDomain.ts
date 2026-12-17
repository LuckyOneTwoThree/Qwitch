import { isApiProviderToolId } from "../types/apiProvider";
import type { MessageKey } from "../i18n";
import type {
  AccountPool,
  AgentBinding,
  AgentExposedModel,
  GatewayRuntimeState,
  MemberTier,
  PoolMember,
  PoolModelPolicy,
  TargetAgentId,
  UpstreamAccountCandidate,
  UpstreamChannel,
  UpstreamModelOption,
  WireProtocolKind,
} from "../types/pool";
import { getPluginById } from "./pluginCatalog";
import { getExposedVendorName, getToolDisplayOrder } from "./toolRegistry";

/**
 * 档位元数据只保留样式与词典键：可见文案一律走 `t(shortLabelKey)`，
 * 避免中文标签在英文界面直接漏出（`scripts/i18n-hardcoded-audit.mjs` 会拦）。
 */
export const MEMBER_TIER_META: Record<
  MemberTier,
  { shortLabelKey: MessageKey; badgeClass: string }
> = {
  t1_primary: {
    shortLabelKey: "pool.tier.t1_primary.short",
    badgeClass:
      "border-brand-500/30 bg-brand-500/12 text-brand-800 dark:border-brand-400/35 dark:text-brand-200",
  },
  t2_backup: {
    shortLabelKey: "pool.tier.t2_backup.short",
    badgeClass:
      "border-sky-500/30 bg-sky-500/12 text-sky-800 dark:border-sky-400/30 dark:text-sky-200",
  },
  t3_fallback: {
    shortLabelKey: "pool.tier.t3_fallback.short",
    badgeClass:
      "border-zinc-400/35 bg-zinc-500/10 text-zinc-700 dark:border-zinc-600 dark:text-zinc-300",
  },
};

/**
 * 解析档位短标签：已知档位走词典，未知档位回退为原始值（不抛错、不漏中文）。
 */
export function resolveMemberTierShortLabel(
  tier: MemberTier,
  translate: (key: MessageKey) => string
): string {
  const meta = MEMBER_TIER_META[tier];
  return meta ? translate(meta.shortLabelKey) : tier;
}

export const WIRE_PROTOCOL_META: Record<
  WireProtocolKind,
  { label: string; badgeClass: string }
> = {
  openai_responses: {
    label: "Responses",
    badgeClass:
      "border-emerald-500/25 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300",
  },
  anthropic_messages: {
    label: "Anthropic",
    badgeClass:
      "border-amber-500/25 bg-amber-500/10 text-amber-700 dark:text-amber-300",
  },
  openai_chat: {
    label: "Chat",
    badgeClass:
      "border-sky-500/25 bg-sky-500/10 text-sky-700 dark:text-sky-300",
  },
};

export interface CatalogModelEntry extends UpstreamModelOption {
  label: string;
  protocol: WireProtocolKind;
}

function makeCatalogModel(
  id: string,
  displayName: string,
  vendorWireId: string,
  family: string,
  protocol: WireProtocolKind = "openai_chat",
  creditMultiplier?: number,
  isFree = false
): CatalogModelEntry {
  return {
    id,
    label: displayName,
    displayName,
    vendorWireId,
    family,
    protocol,
    creditMultiplier,
    isFree,
    source: "catalog",
  };
}

export const UPSTREAM_MODEL_OPTIONS: Record<string, CatalogModelEntry[]> = {
  workbuddy: [
    makeCatalogModel("deepseek-v4-pro", "DeepSeek-V4-Pro", "deepseek-v4-pro", "DeepSeek", "openai_chat", 0.51),
    makeCatalogModel("deepseek-v4.1-flash", "DeepSeek-V4.1-Flash", "deepseek-v4.1-flash", "DeepSeek", "openai_chat", 0.11),
    makeCatalogModel("glm-5.3", "GLM-5.3", "glm-5.3", "GLM", "openai_chat", 0.69),
    makeCatalogModel("glm-5.3-flash", "GLM-5.3-Flash", "glm-5.3-flash", "GLM", "openai_chat", 0.08),
    makeCatalogModel("glm-5.2", "GLM-5.2", "glm-5.2", "GLM", "openai_chat", 0.79),
    makeCatalogModel("kimi-k3.1-pro", "Kimi-K3.1-Pro", "kimi-k3.1-pro", "Kimi", "openai_chat", 0.97),
    makeCatalogModel("kimi-k3", "Kimi-K3", "kimi-k3-1", "Kimi", "openai_chat", 1.62),
    makeCatalogModel("kimi-k2.8-preview", "Kimi-K2.8-Preview", "kimi-k2.8-preview", "Kimi", "openai_chat", 0.77),
    makeCatalogModel("minimax-m3.1-flash", "MiniMax-M3.1-Flash", "minimax-m3.1-flash", "MiniMax", "openai_chat", 0.08),
    makeCatalogModel("step-5-preview", "Step-5-Preview", "step-5-preview", "Step", "openai_chat", 0.33),
    makeCatalogModel("mimo-v2.6-pro", "MiMo-V2.6-Pro", "mimo-v2.6-pro", "MiMo", "openai_chat", 0.13),
    makeCatalogModel("hy4flash-free", "Hy4-Flash-Free", "hy4flash-free", "Hunyuan", "openai_chat", 0, true),
    makeCatalogModel("hy4std", "Hy4", "hy4std", "Hunyuan", "openai_chat", 0.29),
    makeCatalogModel("hy4flash", "Hy4-Flash", "hy4flash", "Hunyuan", "openai_chat", 0.03),
    makeCatalogModel("space-bunny", "Space-Bunny", "space-bunny", "Hunyuan", "openai_chat", 0.08),
  ],
  workbuddy_ai: [
    makeCatalogModel("auto", "Auto", "auto", "Other", "openai_chat", 0.15),
    makeCatalogModel("max-model", "Max", "max-model", "Other", "openai_chat", 1.33),
    makeCatalogModel("hy4std", "Hy4", "hy4std", "Hunyuan", "openai_chat", 0.29),
    makeCatalogModel("hy4flash", "Hy4-Flash", "hy4flash", "Hunyuan", "openai_chat", 0.03),
    makeCatalogModel("hy4flash-free", "Hy4-Flash-Free", "hy4flash-free", "Hunyuan", "openai_chat", 0, true),
    makeCatalogModel("deepseek-v4.1-flash-sg", "DeepSeek-V4.1-Flash-SG", "deepseek-v4.1-flash-sg", "DeepSeek", "openai_chat", 0.11),
    makeCatalogModel("deepseek-v4.1-flash", "DeepSeek-V4.1-Flash", "deepseek-v4.1-flash", "DeepSeek", "openai_chat", 0),
    makeCatalogModel("gpt-6.3-astra", "GPT-6.3-Astra", "gpt-6.3-astra", "GPT", "openai_chat", 4.34),
    makeCatalogModel("gpt-6.2-astra", "GPT-6.2-Astra", "gpt-6.2-astra", "GPT", "openai_chat", 4.34),
    makeCatalogModel("gpt-6-astra", "GPT-6-Astra", "gpt-6-astra", "GPT", "openai_chat", 6.67),
    makeCatalogModel("gpt-6.2-sol", "GPT-6.2-Sol", "gpt-6.2-sol", "GPT", "openai_chat", 1.09),
    makeCatalogModel("gpt-6.1-sol", "GPT-6.1-Sol", "gpt-6.1-sol", "GPT", "openai_chat", 1.33),
    makeCatalogModel("gpt-6-sol", "GPT-6-Sol", "gpt-6-sol", "GPT", "openai_chat", 1.33),
    makeCatalogModel("gpt-6.1-terra", "GPT-6.1-Terra", "gpt-6.1-terra", "GPT", "openai_chat", 0.54),
    makeCatalogModel("gpt-6-luna", "GPT-6-Luna", "gpt-6-luna", "GPT", "openai_chat", 0.07),
    makeCatalogModel("gpt-5.6-sol", "GPT-5.6-Sol", "gpt-5.6-sol", "GPT", "openai_chat", 3.47),
    makeCatalogModel("gpt-5.6-terra", "GPT-5.6-Terra", "gpt-5.6-terra", "GPT", "openai_chat", 1.39),
    makeCatalogModel("gpt-5.6-luna", "GPT-5.6-Luna", "gpt-5.6-luna", "GPT", "openai_chat", 0.14),
    makeCatalogModel("grok-4.7", "Grok-4.7", "grok-4.7", "Grok", "openai_chat", 1.9),
    makeCatalogModel("gemini-3.8-flash", "Gemini-3.8-Flash", "gemini-3.8-flash", "Gemini", "openai_chat", 0.95),
    makeCatalogModel("gemini-4-hydrogen", "Gemini-4-Hydrogen", "gemini-4-hydrogen", "Gemini", "openai_chat", 1.38),
    makeCatalogModel("gemini-4-argon", "Gemini-4-Argon", "gemini-4-argon", "Gemini", "openai_chat", 2.04),
    makeCatalogModel("glm-5.4", "GLM-5.4", "glm-5.4", "GLM", "openai_chat", 0.69),
    makeCatalogModel("glm-5.3", "GLM-5.3", "glm-5.3", "GLM", "openai_chat", 0.69),
    makeCatalogModel("glm-5.3-flash", "GLM-5.3-Flash", "glm-5.3-flash", "GLM", "openai_chat", 0.08),
    makeCatalogModel("kimi-k3.1-pro", "Kimi-K3.1-Pro", "kimi-k3.1-pro", "Kimi", "openai_chat", 0.97),
    makeCatalogModel("kimi-k3.1-pro-highspeed", "Kimi-K3.1-Pro-Highspeed", "kimi-k3.1-pro-highspeed", "Kimi", "openai_chat", 1.56),
    makeCatalogModel("kimi-k3", "Kimi-K3", "kimi-k3", "Kimi", "openai_chat", 1.62),
    makeCatalogModel("minimax-m4", "MiniMax-M4", "minimax-m4", "MiniMax", "openai_chat", 0.35),
    makeCatalogModel("minimax-m3.1-flash", "MiniMax-M3.1-Flash", "minimax-m3.1-flash", "MiniMax", "openai_chat", 0.08),
    makeCatalogModel("step-5", "Step-5", "step-5", "Step", "openai_chat", 0.33),
  ],
  minimax_code_cn: [
    makeCatalogModel("minimax-m3.1-flash", "MiniMax-M3.1-Flash", "MiniMax-M3.1-Flash-Preview", "MiniMax", "anthropic_messages"),
    makeCatalogModel("minimax-m3", "MiniMax-M3", "MiniMax-M3", "MiniMax", "anthropic_messages"),
    makeCatalogModel("minimax-m2.7", "MiniMax-M2.7", "MiniMax-M2.7", "MiniMax", "anthropic_messages"),
    makeCatalogModel("minimax-m2.7-highspeed", "MiniMax-M2.7-Highspeed", "MiniMax-M2.7-highspeed", "MiniMax", "anthropic_messages"),
  ],
  qoder_cn: [
    makeCatalogModel("deepseek-v4-pro", "DeepSeek-V4-Pro", "dmodel", "DeepSeek", "openai_chat", 0.5),
    makeCatalogModel("deepseek-v4.1-flash", "DeepSeek-V4.1-Flash", "dfmodel", "DeepSeek", "openai_chat", 0.1),
    makeCatalogModel("glm-5.3", "GLM-5.3", "gmodel", "GLM", "openai_chat", 0.8),
    makeCatalogModel("glm-5.3-flash", "GLM-5.3-Flash", "gfmodel", "GLM", "openai_chat", 0.1),
    makeCatalogModel("kimi-k3.1-pro", "Kimi-K3.1-Pro", "kmodel_latest", "Kimi", "openai_chat", 1.0),
    makeCatalogModel("kimi-k2.8-preview", "Kimi-K2.8-Preview", "kmodel", "Kimi", "openai_chat", 0.8),
    makeCatalogModel("minimax-m3.1-flash", "MiniMax-M3.1-Flash", "mmodel", "MiniMax", "openai_chat", 0.1),
    makeCatalogModel("qwen4-max", "Qwen4-Max", "qmodel_latest", "Qwen", "openai_chat", 0.4),
    makeCatalogModel("qwen3.8-max", "Qwen3.8-Max", "qmodel_38max", "Qwen", "openai_chat", 0.5),
    makeCatalogModel("qwen3.8-flash", "Qwen3.8-Flash", "qfmodel", "Qwen", "openai_chat", 0.1),
    makeCatalogModel("step-5-preview", "Step-5-Preview", "jmodel", "Step", "openai_chat", 0.3),
    makeCatalogModel("fast", "Fast", "fast", "Other", "openai_chat", 0.6),
  ],
  trae_cn: [
    makeCatalogModel("deepseek-v4-pro", "DeepSeek-V4-Pro", "DeepSeek-V4-Pro", "DeepSeek", "openai_chat", 0.72),
    makeCatalogModel("deepseek-v4.1-flash", "DeepSeek-V4.1-Flash", "deepseek-v4.1-flash", "DeepSeek", "openai_chat", 0.12),
    makeCatalogModel("glm-5.3", "GLM-5.3", "glm-5.3", "GLM", "openai_chat", 0.78),
    makeCatalogModel("glm-5.3-flash", "GLM-5.3-Flash", "glm-5.3-flash", "GLM", "openai_chat", 0.08),
    makeCatalogModel("glm-5.2", "GLM-5.2", "glm-5.2", "GLM", "openai_chat", 0.78),
    makeCatalogModel("kimi-k3.1-pro", "Kimi-K3.1-Pro", "kimi-k3.1-pro", "Kimi", "openai_chat", 1.2),
    makeCatalogModel("kimi-k3", "Kimi-K3", "kimi-k3", "Kimi", "openai_chat", 1.83),
    makeCatalogModel("kimi-k2.8-preview", "Kimi-K2.8-Preview", "kimi-k2.8-preview", "Kimi", "openai_chat", 0.98),
    makeCatalogModel("kimi-k2.7-code", "Kimi-K2.7-Code", "kimi-k2.7-code", "Kimi", "openai_chat", 0.83),
    makeCatalogModel("minimax-m3.1-flash", "MiniMax-M3.1-Flash", "minimax-m3.1-flash", "MiniMax", "openai_chat", 0.09),
    makeCatalogModel("minimax-m3", "MiniMax-M3", "minimax-m3", "MiniMax", "openai_chat", 0.26),
    makeCatalogModel("qwen3.8-flash", "Qwen3.8-Flash", "qwen3.8-flash", "Qwen", "openai_chat", 0.08),
    makeCatalogModel("step-5-preview", "Step-5-Preview", "step-5-preview", "Step", "openai_chat", 0.48),
    makeCatalogModel("mimo-v2.6-pro", "MiMo-V2.6-Pro", "mimo-v2.6-pro", "MiMo", "openai_chat", 0.15),
    makeCatalogModel("doubao-seed-2.1-pro", "Doubao-Seed-2.1-Pro", "Doubao-Seed-2.1-Pro", "Doubao", "openai_chat", 0.8),
    makeCatalogModel("doubao-seed-2.1-turbo", "Doubao-Seed-2.1-Turbo", "Doubao-Seed-2.1-Turbo", "Doubao", "openai_chat", 0.2),
    makeCatalogModel("doubao-seed-code", "Doubao-Seed-Code", "Doubao-Seed-Code", "Doubao", "openai_chat", 0.06),
  ],
  lobsterai: [
    makeCatalogModel("deepseek-v4-pro", "DeepSeek-V4-Pro", "deepseek-v4-pro", "DeepSeek"),
    makeCatalogModel("deepseek-v4.1-flash", "DeepSeek-V4.1-Flash", "deepseek-v4.1-flash", "DeepSeek"),
    makeCatalogModel("glm-5.3", "GLM-5.3", "glm-5.3", "GLM"),
    makeCatalogModel("kimi-k3.1-pro", "Kimi-K3.1-Pro", "kimi-k3.1-pro", "Kimi"),
    makeCatalogModel("qwen4-max", "Qwen4-Max", "qwen4-max", "Qwen"),
  ],
  doubaowork: [
    makeCatalogModel("doubao-seed-2.1-pro", "Doubao-Seed-2.1-Pro", "Doubao-Seed-2.1-Pro", "Doubao"),
    makeCatalogModel("doubao-seed-code", "Doubao-Seed-Code", "Doubao-Seed-Code", "Doubao"),
    makeCatalogModel("deepseek-v4-pro", "DeepSeek-V4-Pro", "DeepSeek-V4-Pro", "DeepSeek"),
    makeCatalogModel("glm-5.3", "GLM-5.3", "GLM-5.3", "GLM"),
    makeCatalogModel("kimi-k3.1-pro", "Kimi-K3.1-Pro", "Kimi-K3.1-Pro", "Kimi"),
  ],
  // 码道没有可靠的模型目录接口：这里不再编造（历史上的 deepseek-v4-pro /
  // glm-5.3 / glm-5.2 / openPangu 与真实账号可用模型不符）。改由客户端日志探测 + 内置预设。
  codearts: [],
  custom_api_key: [
    makeCatalogModel("deepseek-v4-pro", "DeepSeek-V4-Pro", "deepseek-v4-pro", "DeepSeek"),
    makeCatalogModel("glm-5.3", "GLM-5.3", "glm-5.3", "GLM"),
    makeCatalogModel("deepseek-chat", "deepseek-chat", "deepseek-chat", "DeepSeek"),
    makeCatalogModel("claude-sonnet-4.6", "claude-sonnet-4.6", "claude-sonnet-4.6", "Claude", "anthropic_messages"),
  ],
};

function mergeFallbackModelIds(
  base: CatalogModelEntry[],
  extraIds: string[],
  toolId: string
): CatalogModelEntry[] {
  const seen = new Set(base.map((m) => m.id));
  const out = [...base];
  for (const id of extraIds) {
    if (!seen.has(id)) {
      seen.add(id);
      out.push(
        makeCatalogModel(
          id,
          id,
          id,
          "Other",
          toolId === "minimax_code_cn" ? "anthropic_messages" : "openai_chat"
        )
      );
    }
  }
  return out;
}

export function getCandidateModelOptions(
  candidate: UpstreamAccountCandidate
): CatalogModelEntry[] {
  const proto = (id: string): WireProtocolKind =>
    candidate.toolId === "minimax_code_cn" ||
    (candidate.toolId === "custom_api_key" && isAnthropicModelName(id))
      ? "anthropic_messages"
      : "openai_chat";

  if (candidate.modelOptions && candidate.modelOptions.length > 0) {
    return candidate.modelOptions.map((m) => ({
      ...m,
      label: m.displayName || m.id,
      protocol: proto(m.id),
    }));
  }
  const fallback = UPSTREAM_MODEL_OPTIONS[candidate.toolId] ?? [];
  return mergeFallbackModelIds(fallback, candidate.defaultModels ?? [], candidate.toolId);
}

export function getMemberModelOptions(
  member: Pick<PoolMember, "accountId" | "toolId" | "supportedModels">,
  candidates: UpstreamAccountCandidate[]
): CatalogModelEntry[] {
  const matched = candidates.find((c) => c.accountId === member.accountId);
  const base = matched
    ? getCandidateModelOptions(matched)
    : (UPSTREAM_MODEL_OPTIONS[member.toolId] ?? []);
  return mergeFallbackModelIds(base, member.supportedModels, member.toolId);
}

export function formatModelRateBadge(
  opt?: Pick<UpstreamModelOption, "creditMultiplier" | "isFree">
): string | null {
  if (!opt) return null;
  if (opt.isFree) return "免费";
  if (typeof opt.creditMultiplier === "number" && opt.creditMultiplier > 0) {
    const rounded = Number(opt.creditMultiplier.toFixed(2));
    return `${rounded}×`;
  }
  return null;
}

export const TOOL_DEFAULT_CHANNEL: Record<string, UpstreamChannel> = {
  minimax_code_cn: "rust_native",
  workbuddy: "opencode_bridge",
  workbuddy_ai: "opencode_bridge",
  qoder_cn: "opencode_bridge",
  trae_cn: "opencode_bridge",
  lobsterai: "opencode_bridge",
  doubaowork: "opencode_bridge",
  codearts: "opencode_bridge",
  codex_sub: "opencode_bridge",
  github_copilot: "opencode_bridge",
  claude_sub: "rust_native",
  custom_api_key: "api_key",
};

export const SCOPED_TOOL_IDS = new Set([
  "workbuddy",
  "workbuddy_ai",
  "minimax_code_cn",
  "qoder_cn",
  "qoder",
  "trae_cn",
  "trae",
  "lobsterai",
  "doubaowork",
  "codearts",
  "codex_sub",
  "github_copilot",
  "claude_sub",
  "custom_api_key",
]);

function isRegisteredScopedEgress(prefix: string): boolean {
  if (SCOPED_TOOL_IDS.has(prefix) || isApiProviderToolId(prefix)) {
    return true;
  }
  const plugin = getPluginById(prefix);
  return Boolean(plugin && (plugin.kind === "egress" || plugin.kind === "hybrid"));
}

export function splitScopedModelId(raw: string): {
  toolId: string | null;
  modelId: string;
} {
  const trimmed = raw.trim();
  const slashIdx = trimmed.indexOf("/");
  if (slashIdx > 0) {
    const prefix = trimmed.slice(0, slashIdx);
    const rest = trimmed.slice(slashIdx + 1).trim();
    if (isRegisteredScopedEgress(prefix) && rest.length > 0) {
      return { toolId: prefix, modelId: rest };
    }
  }
  return { toolId: null, modelId: trimmed };
}

export function formatScopedModelId(toolId: string, modelId: string): string {
  const { modelId: bare } = splitScopedModelId(modelId);
  return `${toolId}/${bare}`;
}

export function getCatalogModelsForTool(
  toolId: string,
  candidates: UpstreamAccountCandidate[] = []
): CatalogModelEntry[] {
  const catalog = UPSTREAM_MODEL_OPTIONS[toolId] ?? [];
  const catalogMap = new Map(catalog.map((c) => [c.id, c]));
  const result: CatalogModelEntry[] = [];
  const indexById = new Map<string, number>();

  const contextScore = (entry: {
    contextWindowTiers?: UpstreamModelOption["contextWindowTiers"];
    contextSource?: string;
    contextWindow?: number;
  }) => {
    let score = 0;
    if ((entry.contextWindowTiers?.length ?? 0) > 1) score += 4;
    if (entry.contextSource === "live" || entry.contextSource === "manual") score += 2;
    else if (entry.contextSource === "preset") score += 1;
    if (entry.contextWindow && entry.contextWindow > 0) score += 1;
    return score;
  };

  for (const cand of candidates) {
    if (cand.toolId !== toolId || !cand.modelOptions) continue;
    for (const opt of cand.modelOptions) {
      const base = catalogMap.get(opt.id);
      const entry: CatalogModelEntry = {
        id: opt.id,
        label: opt.displayName || base?.label || opt.id,
        displayName: opt.displayName || base?.displayName || opt.id,
        vendorWireId: opt.vendorWireId || base?.vendorWireId || opt.id,
        family: opt.family || base?.family || "Other",
        protocol:
          base?.protocol ??
          (toolId === "minimax_code_cn" ? "anthropic_messages" : "openai_chat"),
        creditMultiplier: opt.creditMultiplier ?? base?.creditMultiplier,
        isFree: opt.isFree ?? base?.isFree ?? false,
        contextWindow: opt.contextWindow ?? base?.contextWindow,
        maxOutputTokens: opt.maxOutputTokens ?? base?.maxOutputTokens,
        contextWindowTiers: opt.contextWindowTiers ?? base?.contextWindowTiers,
        contextSource: opt.contextSource ?? base?.contextSource,
        source: opt.source || base?.source || "catalog",
      };
      const existingIdx = indexById.get(opt.id);
      if (existingIdx !== undefined) {
        if (contextScore(entry) > contextScore(result[existingIdx])) {
          result[existingIdx] = {
            ...result[existingIdx],
            contextWindow: entry.contextWindow,
            maxOutputTokens: entry.maxOutputTokens,
            contextWindowTiers: entry.contextWindowTiers,
            contextSource: entry.contextSource,
          };
        }
        continue;
      }
      indexById.set(opt.id, result.length);
      result.push(entry);
    }
  }

  for (const item of catalog) {
    if (indexById.has(item.id)) continue;
    indexById.set(item.id, result.length);
    result.push(item);
  }
  return result;
}

export function isAnthropicModelName(modelId: string): boolean {
  return /claude|sonnet|opus|haiku|fable|mythos|anthropic/i.test(modelId);
}

export function buildClaudeModelAlias(poolSlug: string, modelId: string): string {
  const { toolId, modelId: bare } = splitScopedModelId(modelId);
  if (isAnthropicModelName(bare) && !toolId) {
    return bare;
  }
  const seed = `${poolSlug}/${modelId}`;
  let hash = 2166136261;
  for (let i = 0; i < seed.length; i++) {
    hash ^= seed.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  const suffix = (hash >>> 0).toString(16).padStart(6, "0").slice(0, 6);
  return `mythos-qwitch-${suffix}`;
}

export function syncPoolModelPolicies(
  slug: string,
  members: PoolMember[],
  existing: PoolModelPolicy[] = [],
  defaultEnabledIds?: Set<string>
): PoolModelPolicy[] {
  const existingMap = new Map(existing.map((p) => [p.modelId, p]));
  const uniqueModelIds: string[] = [];
  const seen = new Set<string>();
  for (const m of members) {
    for (const modelId of m.supportedModels) {
      if (!seen.has(modelId)) {
        seen.add(modelId);
        uniqueModelIds.push(modelId);
      }
    }
  }
  return uniqueModelIds.map((modelId) => {
    const prev = existingMap.get(modelId);
    if (prev) {
      return {
        ...prev,
        claudeAliasId: prev.claudeAliasId ?? buildClaudeModelAlias(slug, modelId),
      };
    }
    return {
      modelId,
      enabled: defaultEnabledIds ? defaultEnabledIds.has(modelId) : true,
      fallbackModelId: null,
      claudeAliasId: buildClaudeModelAlias(slug, modelId),
    };
  });
}

export function isHeterogeneousPool(members: PoolMember[]): boolean {
  const distinctTools = new Set(
    members.filter((m) => m.toolId !== "custom_api_key").map((m) => m.toolId)
  );
  return distinctTools.size > 1;
}

export function computePoolAggregateQuota(members: PoolMember[]): number {
  const active = members.filter(
    (m) =>
      m.toolId !== "custom_api_key" &&
      m.enabled &&
      m.accountStatus !== "risk_paused" &&
      m.accountStatus !== "expired"
  );
  if (active.length === 0) return 0;
  const sum = active.reduce((acc, m) => acc + m.quotaPercent, 0);
  return Math.round(sum / active.length);
}

export function computePoolServingAccounts(
  pool: AccountPool,
  modelId: string,
  nowMs = Date.now()
): {
  total: number;
  healthy: number;
  tierSummary: string;
} {
  const { toolId: scopedTid, modelId: bareModel } = splitScopedModelId(modelId);
  const serving = pool.members.filter(
    (m) =>
      (!scopedTid || m.toolId === scopedTid) &&
      m.supportedModels.some(
        (id) => id === modelId || splitScopedModelId(id).modelId === bareModel
      )
  );
  let healthy = 0;
  let t1 = 0;
  let t2 = 0;
  let t3 = 0;
  for (const m of serving) {
    if (m.tier === "t1_primary") t1 += 1;
    else if (m.tier === "t2_backup") t2 += 1;
    else t3 += 1;

    const cooled = typeof m.cooldownUntilMs === "number" && m.cooldownUntilMs > nowMs;
    const skipped = pool.skipActiveClientAccount && Boolean(m.isActiveOnClient);
    if (
      m.enabled &&
      m.accountStatus !== "risk_paused" &&
      m.accountStatus !== "expired" &&
      !cooled &&
      !skipped
    ) {
      healthy += 1;
    }
  }
  const parts: string[] = [];
  if (t1 > 0) parts.push(`T1×${t1}`);
  if (t2 > 0) parts.push(`T2×${t2}`);
  if (t3 > 0) parts.push(`T3×${t3}`);
  return {
    total: serving.length,
    healthy,
    tierSummary: parts.join(" · ") || "无成员",
  };
}

export function makeDefaultModelKey(poolId: string, modelId: string): string {
  return `${poolId}::${modelId}`;
}

/**
 * 汇总「实时探测到的模型展示名」，key 为 `工具/模型ID`。
 *
 * 静态目录里的展示名是人工维护的兜底值，可能与上游当前下发的名称不一致
 * （例如上游把 `kimi-k3` 改名为 `Kimi K3.1`）。实时探测结果优先。
 */
export function buildLiveModelLabels(
  candidates: UpstreamAccountCandidate[] = []
): Map<string, string> {
  const map = new Map<string, string>();
  for (const cand of candidates) {
    for (const opt of cand.modelOptions ?? []) {
      const name = opt.displayName?.trim();
      if (!name) continue;
      const key = `${cand.toolId}/${opt.id}`;
      const existing = map.get(key);
      if (!existing || opt.source === "live") {
        map.set(key, name);
      }
    }
  }
  return map;
}

/**
 * 汇总「各 Agent 暴露给客户端的模型」。
 *
 * 左侧 Agent 列表、托盘面板都要按 Agent 展开这张表。**实时探测到的展示名必须一起传**
 * （参数是必填的，不给就编译不过）：静态目录里的展示名是人工维护的兜底值，可能与上游
 * 当前下发的名称不一致（例如上游把 `kimi-k3` 改名为 `Kimi K3.1`）。
 * 漏传时列表里显示的是旧名字，与右侧详情页显示的实时名字对不上。
 */
export function computeExposedModelsByAgent(
  bindings: Array<
    Pick<AgentBinding, "agentId" | "mountedPoolIds" | "defaultModelKey">
  >,
  allPools: AccountPool[],
  nowMs: number,
  liveModelLabels: Map<string, string>
): Map<string, AgentExposedModel[]> {
  const map = new Map<string, AgentExposedModel[]>();
  for (const b of bindings) {
    map.set(
      b.agentId,
      computeAgentExposedModels(b, allPools, nowMs, liveModelLabels)
    );
  }
  return map;
}

export function computeAgentExposedModels(
  binding: Pick<AgentBinding, "agentId" | "mountedPoolIds" | "defaultModelKey">,
  allPools: AccountPool[],
  nowMs = Date.now(),
  liveModelLabels?: Map<string, string>
): AgentExposedModel[] {
  const mountedPools = binding.mountedPoolIds
    .map((id) => allPools.find((p) => p.id === id))
    .filter((p): p is AccountPool => Boolean(p && p.enabled));

  const rawItems: {
    pool: AccountPool;
    policy: PoolModelPolicy;
    serving: ReturnType<typeof computePoolServingAccounts>;
  }[] = [];

  for (const pool of mountedPools) {
    for (const policy of pool.modelPolicies) {
      if (!policy.enabled) continue;
      const serving = computePoolServingAccounts(pool, policy.modelId, nowMs);
      if (serving.total === 0) continue;
      rawItems.push({ pool, policy, serving });
    }
  }

  const modelCount = new Map<string, number>();
  for (const item of rawItems) {
    modelCount.set(item.policy.modelId, (modelCount.get(item.policy.modelId) ?? 0) + 1);
  }

  const keys = rawItems.map((item) => makeDefaultModelKey(item.pool.id, item.policy.modelId));
  const hasExplicitDefault =
    Boolean(binding.defaultModelKey) && keys.includes(binding.defaultModelKey as string);

  const internalCollision = (modelId: string) => (modelCount.get(modelId) ?? 0) > 1;
  const isClaude = binding.agentId === "claude_desktop";

  /**
   * 计算某个策略的对外 wire ID（必须与 Rust 侧 `build_exposed_wire_id` 保持一致）：
   * - Claude Desktop 走伪装别名；
   * - API 厂商用**显示名**做前缀（内部 id 是哈希，客户端下拉会显示成乱码）；
   * - `useToolIdPrefix` 为真时退回内部 tool id，用于消除显示名撞车造成的重复对外 ID。
   */
  const buildWireModelId = (
    pool: AccountPool,
    policy: PoolModelPolicy,
    collision: boolean,
    useToolIdPrefix: boolean
  ): string => {
    const { toolId: scopedTid, modelId: bareModel } = splitScopedModelId(policy.modelId);
    if (isClaude) {
      return scopedTid && isAnthropicModelName(bareModel) && !collision
        ? bareModel
        : policy.claudeAliasId ?? buildClaudeModelAlias(pool.slug, policy.modelId);
    }
    if (!scopedTid) return `${pool.slug}/${policy.modelId}`;
    const prefix =
      !useToolIdPrefix && isApiProviderToolId(scopedTid)
        ? getExposedVendorName(scopedTid)
        : scopedTid;
    return collision ? `${pool.slug}/${prefix}/${bareModel}` : `${prefix}/${bareModel}`;
  };

  // 先按「显示名前缀」算出基础 wire ID 并统计撞车：撞车条目改用内部 tool id 前缀。
  const baseWireIds = rawItems.map(({ pool, policy }) =>
    buildWireModelId(pool, policy, internalCollision(policy.modelId), false)
  );
  const wireCount = new Map<string, number>();
  for (const id of baseWireIds) {
    wireCount.set(id, (wireCount.get(id) ?? 0) + 1);
  }

  return rawItems.map(({ pool, policy, serving }, idx) => {
    const key = keys[idx];
    const collision = internalCollision(policy.modelId);
    const wireCollision = (wireCount.get(baseWireIds[idx]) ?? 0) > 1;
    const { toolId: scopedTid, modelId: bareModel } = splitScopedModelId(policy.modelId);
    const humanLabel = scopedTid
      ? (liveModelLabels?.get(`${scopedTid}/${bareModel}`) ??
        UPSTREAM_MODEL_OPTIONS[scopedTid]?.find((o) => o.id === bareModel)?.displayName ??
        bareModel)
      : policy.modelId;
    let displayName = scopedTid
      ? collision
        ? `${getExposedVendorName(scopedTid)} · ${humanLabel} · ${pool.name}`
        : `${getExposedVendorName(scopedTid)} · ${humanLabel}`
      : collision
        ? `${policy.modelId} · ${pool.name}`
        : policy.modelId;
    const wireModelId = buildWireModelId(pool, policy, collision, wireCollision);
    // 显示名前缀撞车时，展示名补上内部 tool id，界面才能区分两个同名厂商。
    const displayCollision = wireCollision && Boolean(scopedTid) && !isClaude;
    if (displayCollision) {
      displayName = `${displayName} · ${scopedTid}`;
    }
    return {
      key,
      poolId: pool.id,
      poolName: pool.name,
      modelId: policy.modelId,
      displayName,
      wireModelId,
      isClaudeDisguised: isClaude && wireModelId !== bareModel,
      accountCount: serving.total,
      healthyAccountCount: serving.healthy,
      tierSummary: serving.tierSummary,
      isDefault: hasExplicitDefault ? key === binding.defaultModelKey : idx === 0,
      collision: displayCollision ? true : collision,
    };
  });
}

export interface ExposedModelVendorGroup {
  /** 厂商 tool id；旧数据的裸模型 id 无法归属厂商时为 null */
  toolId: string | null;
  items: AgentExposedModel[];
}

/**
 * 按上游厂商给「生效模型」分组，供 Agent 接入页按 Trae / WorkBuddy / API 资产分区展示。
 *
 * 只有一个厂商时返回空数组（不分组），避免给单厂商方案增加无意义的层级；
 * 厂商顺序与侧栏 `getToolDisplayOrder()` 一致，未识别厂商排最后；组内默认模型置顶。
 */
export function groupExposedModelsByVendor(
  models: AgentExposedModel[]
): ExposedModelVendorGroup[] {
  const buckets = new Map<string, ExposedModelVendorGroup>();
  for (const item of models) {
    const { toolId } = splitScopedModelId(item.modelId);
    const key = toolId ?? "";
    const bucket = buckets.get(key) ?? { toolId: toolId ?? null, items: [] };
    bucket.items.push(item);
    buckets.set(key, bucket);
  }
  if (buckets.size <= 1) return [];
  const orderIndex = new Map(getToolDisplayOrder().map((id, idx) => [id, idx]));
  const rank = (toolId: string | null) =>
    toolId ? orderIndex.get(toolId) ?? Number.MAX_SAFE_INTEGER : Number.MAX_SAFE_INTEGER;
  return [...buckets.values()]
    .map((group) => ({
      ...group,
      // 默认模型必须一眼可见，置顶；其余保持方案里的原有顺序
      items: [...group.items].sort((a, b) => Number(b.isDefault) - Number(a.isDefault)),
    }))
    .sort((a, b) => {
      // 未识别厂商固定排最后，避免旧数据混到 Trae / WorkBuddy 之间
      if (a.toolId === null && b.toolId !== null) return 1;
      if (b.toolId === null && a.toolId !== null) return -1;
      const delta = rank(a.toolId) - rank(b.toolId);
      if (delta !== 0) return delta;
      const nameA = a.toolId ? getExposedVendorName(a.toolId) : "";
      const nameB = b.toolId ? getExposedVendorName(b.toolId) : "";
      return nameA.localeCompare(nameB);
    });
}

export const INITIAL_GATEWAY_STATE: GatewayRuntimeState = {
  running: true,
  host: "127.0.0.1",
  port: 8187,
  bridgeRuntime: "bun_ready",
  bridgeVersion: "Bun 1.2.15",
  globalProxyDetected: true,
};

export function buildAgentConfigSnippets(
  agentId: TargetAgentId,
  mountedPoolIds: string[],
  defaultModelKey: string | null,
  allPools: AccountPool[],
  gateway: GatewayRuntimeState,
  options: AgentBinding["options"],
  isDrifted: boolean
): { beforeSnippet: string; afterSnippet: string } {
  const baseUrl = `http://${gateway.host}:${gateway.port}`;
  const exposed = computeAgentExposedModels(
    { agentId, mountedPoolIds, defaultModelKey },
    allPools
  );
  const defaultItem = exposed.find((e) => e.isDefault) ?? exposed[0] ?? null;
  const fallbackWireModel = defaultItem?.wireModelId ?? "coding-main/deepseek-v4-pro";

  switch (agentId) {
    case "claude_desktop": {
      const targetDir = options.claudeIsolatedTwin
        ? "~/Library/Application Support/Claude-Qwitch-3p"
        : "~/Library/Application Support/Claude-3p";
      const modelMapComment =
        exposed.length > 0
          ? exposed
              .map(
                (m) =>
                  `//   ${m.isDefault ? "★ " : ""}${m.wireModelId} -> display_name: "${m.displayName}" (${m.tierSummary})`
              )
              .join("\n")
          : "//   （当前未挂载号池）";
      return {
        beforeSnippet: `// ${targetDir}/claude_desktop_config.json\n{\n  "deploymentMode": "1p",\n  "mcpServers": { "filesystem": { "command": "npx" } }\n}`,
        afterSnippet: `// ${targetDir}/claude_desktop_config.json\n{\n  "deploymentMode": "3p",\n  "mcpServers": { "filesystem": { "command": "npx" } }\n}\n\n// ${targetDir}/configLibrary/00000000-0000-4000-8000-717769746368.json\n{\n  "inferenceProvider": "gateway",\n  "inferenceGatewayBaseUrl": "${baseUrl}",\n  "inferenceGatewayApiKey": "qwitch-bind-claude-desktop",\n  "inferenceGatewayAuthScheme": "bearer",\n  "disableDeploymentModeChooser": true,\n  "coworkEgressAllowedHosts": ["*"],\n  "toolSearchEnabled": true\n}\n// GET /v1/models 暴露清单（共 ${exposed.length} 个模型，非 Anthropic 名自动正则伪装）:\n${modelMapComment}`,
      };
    }
    case "codex_desktop": {
      const catalogComment =
        exposed.length > 0
          ? exposed
              .map((m) => `#   - ${m.wireModelId} (${m.displayName}, ${m.tierSummary})`)
              .join("\n")
          : "#   - (未挂载号池)";
      return {
        beforeSnippet: `# ~/.codex/config.toml\nmodel = "gpt-5.4"\n# 未写入 Qwitch provider`,
        afterSnippet: `# ~/.codex/config.toml\n# qwitch:managed-start\nmodel_provider = "qwitch"\nmodel = "${fallbackWireModel}"\nmodel_catalog_json = "~/.codex/qwitch_models.json"\n# qwitch:managed-end\n\n[model_providers.qwitch]\nname = "Qwitch Multi-Pool Gateway"\nbase_url = "${baseUrl}/v1"\nwire_api = "responses"\nexperimental_bearer_token = "qwitch-bind-codex-desktop"\nhttp_headers = { "x-openai-actor-authorization" = "qwitch" }\nrequires_openai_auth = true\n# 关联 Catalog 暴露的模型清单（支持在 Codex 内直接切换）:\n${catalogComment}\n# 注：解绑时仅还原顶层 model_provider，保留此表防历史线程加载崩溃`,
      };
    }
    case "dsh": {
      const beforeCreds = isDrifted
        ? `# ~/.dsh/.credentials.yaml  [⚠️ 检测缺失 QWITCH_GATEWAY_KEY]\nrefs:\n  DEEPSEEK_API_KEY: "sk-orig-***"`
        : `# ~/.dsh/.credentials.yaml\nrefs:\n  DEEPSEEK_API_KEY: "sk-orig-***"`;
      const modelsYaml =
        exposed.length > 0
          ? exposed
              .map(
                (m) =>
                  `          - id: "${m.wireModelId}"\n            name: "${m.displayName}"\n            contextWindow: 200000\n            maxTokens: 64000\n            input: [text, image]`
              )
              .join("\n")
          : `          - id: "${fallbackWireModel}"\n            name: "Qwitch Default"\n            contextWindow: 200000\n            maxTokens: 64000\n            input: [text, image]`;
      return {
        beforeSnippet: `# ~/.dsh/profiles/desktop/cordis.patch.yml\n- id: llm-deepseek\n  config:\n    model: deepseek-chat\n\n${beforeCreds}`,
        afterSnippet: `# ~/.dsh/profiles/desktop/cordis.patch.yml\n- id: llm-pi-ai\n  name: "@deepseek-ai/dsh-llm-pi-ai"\n  config:\n    providers:\n      qwitch:\n        displayName: Qwitch\n        apiKeyEnv: QWITCH_GATEWAY_KEY\n        api: openai-completions\n        baseURL: "${baseUrl}/v1"\n        models:\n${modelsYaml}\n        streamIdleTimeoutMs: 600000\n\n# ~/.dsh/.env & ~/.dsh/.credentials.yaml（桌面端强依赖）\nversion: 1\nrefs:\n  QWITCH_GATEWAY_KEY: "qwitch-bind-dsh"`,
      };
    }
    case "opencode": {
      if (options.opencodeSchemaVersion === "v1") {
        const modelsObj = Object.fromEntries(
          exposed.map((m) => [
            m.wireModelId,
            {
              name: m.displayName,
              limit: { context: 200000, output: 64000 },
              modalities: { input: ["text", "image"], output: ["text"] },
              tool_call: true,
            },
          ])
        );
        return {
          beforeSnippet: `// ~/.config/opencode/opencode.jsonc\n{\n  "model": "deepseek/deepseek-chat"\n}`,
          afterSnippet: `// ~/.config/opencode/opencode.jsonc (OpenCode v1)\n${JSON.stringify(
            {
              model: `qwitch/${fallbackWireModel}`,
              provider: {
                qwitch: {
                  npm: "@ai-sdk/openai-compatible",
                  name: "Qwitch 号池网关",
                  options: {
                    baseURL: `${baseUrl}/v1`,
                    apiKey: "qwitch-bind-opencode",
                  },
                  models: modelsObj,
                },
              },
            },
            null,
            2
          )}`,
        };
      }
      const modelsMapV2 = Object.fromEntries(
        exposed.map((m) => [
          m.wireModelId,
          {
            name: m.displayName,
            capabilities: {
              tools: true,
              input: ["text", "image"],
              output: ["text"],
            },
            limit: { context: 200000, output: 64000 },
          },
        ])
      );
      return {
        beforeSnippet: `// ~/.config/opencode/opencode.jsonc\n{\n  "model": "deepseek/deepseek-chat"\n}`,
        afterSnippet: `// ~/.config/opencode/opencode.jsonc (OpenCode v2 providers)\n${JSON.stringify(
          {
            model: `qwitch/${fallbackWireModel}`,
            providers: {
              qwitch: {
                name: "Qwitch 号池网关",
                package: "aisdk:@ai-sdk/openai-compatible",
                settings: {
                  baseURL: `${baseUrl}/v1`,
                  apiKey: "qwitch-bind-opencode",
                },
                models: modelsMapV2,
              },
            },
          },
          null,
          2
        )}`,
      };
    }
    case "mimo": {
      return {
        beforeSnippet: `// ~/.config/mimocode/mimocode.jsonc`,
        afterSnippet: `// ~/.config/mimocode/mimocode.jsonc\n${JSON.stringify(
          {
            model: `qwitch/${fallbackWireModel}`,
            provider: {
              qwitch: {
                npm: "@ai-sdk/openai-compatible",
                name: "Qwitch 号池网关",
                options: { baseURL: `${baseUrl}/v1`, apiKey: "qwitch-bind-mimo" },
                models: {},
              },
            },
          },
          null,
          2
        )}`,
      };
    }
    case "zcode": {
      return {
        beforeSnippet: `// ~/.zcode/v2/config.json`,
        afterSnippet: `// ~/.zcode/v2/config.json\n${JSON.stringify(
          {
            provider: {
              qwitch: {
                name: "Qwitch 号池网关",
                kind: "anthropic",
                options: { apiKey: "qwitch-bind-zcode", baseURL: baseUrl },
                enabled: true,
                source: "custom",
              },
            },
          },
          null,
          2
        )}`,
      };
    }
    case "hermes": {
      const modelsYaml =
        exposed.length > 0
          ? exposed
              .map(
                (m) =>
                  `      "${m.wireModelId}":\n        context_length: 200000`
              )
              .join("\n")
          : "    models: {}";
      return {
        beforeSnippet: `# ~/.hermes/config.yaml\nmodel:\n  provider: nous\n  default: old-model`,
        afterSnippet: `# ~/.hermes/config.yaml\nproviders:\n  qwitch:\n    name: Qwitch\n    base_url: "${baseUrl}/v1"\n    api_key: "qwitch-bind-hermes"\n    api_mode: chat_completions\n    discover_models: false\n${
          exposed.length > 0 ? `    models:\n${modelsYaml}` : modelsYaml
        }\nmodel:\n  provider: qwitch\n  default: "${fallbackWireModel}"`,
      };
    }
    default: {
      return {
        beforeSnippet: `// ${agentId} 原始配置`,
        afterSnippet: `// ${agentId} Qwitch 网关注入 (${baseUrl}/v1, default=${fallbackWireModel})`,
      };
    }
  }
}

export function createInitialAgentBindings(
  pools: AccountPool[],
  gateway: GatewayRuntimeState
): AgentBinding[] {
  const raw: Omit<AgentBinding, "beforeSnippet" | "afterSnippet">[] = [
    {
      agentId: "dsh",
      name: "DeepSeek Harness",
      subtitle: "dsh 桌面端与 Web 代理 · 写入 llm-pi-ai 自定义路由",
      protocol: "openai_chat",
      configPath: "~/.dsh/profiles/desktop/cordis.patch.yml",
      installed: true,
      running: true,
      version: "0.2.1",
      status: "drifted",
      mountedPoolIds: ["pool-deep-reason"],
      defaultModelKey: makeDefaultModelKey("pool-deep-reason", "doubao-seed-2.1-pro"),
      driftReason:
        "检测到 ~/.dsh/.credentials.yaml 缺失 QWITCH_GATEWAY_KEY（仅写入了 .env，dsh 桌面版不读取 .env 会报鉴权缺失）",
      lastHitAt: "1 小时前",
      options: {
        dshDualCredsWritten: false,
      },
    },
    {
      agentId: "opencode",
      name: "OpenCode",
      subtitle: "CLI / TUI / OpenChamber 编码代理 · 支持多号池同列切换",
      protocol: "openai_chat",
      configPath: "~/.config/opencode/opencode.jsonc",
      installed: true,
      running: true,
      version: "2.2.6",
      status: "bound",
      mountedPoolIds: ["pool-coding-main", "pool-fast-daily"],
      defaultModelKey: makeDefaultModelKey("pool-coding-main", "deepseek-v4-pro"),
      lastHitAt: "12 分钟前",
      options: {
        opencodeSchemaVersion: "v2",
      },
    },
    {
      agentId: "codex_desktop",
      name: "Codex 桌面版",
      subtitle: "ChatGPT / Codex App · 独立 [model_providers.qwitch] Responses 端点",
      protocol: "openai_responses",
      configPath: "~/.codex/config.toml",
      installed: true,
      running: true,
      requiresRestartOnGatewayChange: true,
      version: "26.1021",
      status: "unbound",
      mountedPoolIds: [],
      defaultModelKey: null,
      proxyWarning: gateway.globalProxyDetected
        ? "检测到系统开启 HTTP 全局代理，Codex 内置 reqwest 默认不读 macOS 忽略列表，直连 127.0.0.1 可能返回 502（建议设置 NO_PROXY=127.0.0.1,localhost）"
        : undefined,
      options: {
        codexPreserveTable: true,
      },
    },
    {
      agentId: "claude_desktop",
      name: "Claude 桌面版",
      subtitle: "官方 3p 网关模式 · 同时挂载多号池，下拉框直选具体模型",
      protocol: "anthropic_messages",
      configPath: "~/Library/Application Support/Claude-3p/configLibrary/",
      installed: true,
      running: true,
      requiresRestartOnGatewayChange: true,
      version: "2.7032.0",
      status: "bound",
      mountedPoolIds: ["pool-coding-main", "pool-deep-reason"],
      defaultModelKey: makeDefaultModelKey("pool-coding-main", "deepseek-v4-pro"),
      lastHitAt: "3 分钟前",
      options: {
        claudeIsolatedTwin: false,
      },
    },
    {
      agentId: "mimo",
      name: "MiMo Code",
      subtitle: "小米 MiMo / MiMo Code · OpenCode 兼容 provider，直连本地网关",
      protocol: "openai_chat",
      configPath: "~/.config/mimocode/mimocode.jsonc",
      installed: true,
      running: true,
      requiresRestartOnGatewayChange: true,
      version: "MiMo Code",
      status: "unbound",
      mountedPoolIds: [],
      defaultModelKey: null,
      options: { opencodeSchemaVersion: "v1" },
    },
    {
      agentId: "zcode",
      name: "ZCode",
      subtitle: "ZCode 桌面版 · Anthropic Messages 自定义 provider",
      protocol: "anthropic_messages",
      configPath: "~/.zcode/v2/config.json",
      installed: true,
      running: true,
      requiresRestartOnGatewayChange: true,
      version: "ZCode",
      status: "unbound",
      mountedPoolIds: [],
      defaultModelKey: null,
      options: {},
    },
    {
      agentId: "hermes",
      name: "Hermes Agent",
      subtitle: "Nous Hermes Agent · ~/.hermes/config.yaml providers.qwitch",
      protocol: "openai_chat",
      configPath: "~/.hermes/config.yaml",
      installed: true,
      running: false,
      requiresRestartOnGatewayChange: true,
      version: "1.0.4",
      status: "unbound",
      mountedPoolIds: [],
      defaultModelKey: null,
      options: {},
    },
  ];

  return raw.map((item) => {
    const snippets = buildAgentConfigSnippets(
      item.agentId,
      item.mountedPoolIds,
      item.defaultModelKey,
      pools,
      gateway,
      item.options,
      item.status === "drifted"
    );
    return {
      ...item,
      ...snippets,
    };
  });
}

/** 统计号池中当前已启用且至少有一名启用成员支持的去重模型数量。 */
export function countPoolEnabledModels(pool: AccountPool): number {
  const enabledPolicies = new Set(
    pool.modelPolicies.filter((mp) => mp.enabled).map((mp) => mp.modelId)
  );
  const models = new Set<string>();
  for (const m of pool.members) {
    if (!m.enabled) continue;
    for (const rawMid of m.supportedModels) {
      const { toolId, modelId } = splitScopedModelId(rawMid);
      const tid = toolId || m.toolId;
      const scoped = formatScopedModelId(tid, modelId);
      if (
        enabledPolicies.has(rawMid) ||
        enabledPolicies.has(scoped) ||
        (!toolId && enabledPolicies.has(modelId))
      ) {
        models.add(scoped);
      }
    }
  }
  return models.size;
}
