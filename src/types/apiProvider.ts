import type { UpstreamModelOption, WireProtocolKind } from "./pool";

export const API_PROVIDER_PREFIX = "api_";

export function isApiProviderToolId(toolId: string): boolean {
  return toolId.startsWith(API_PROVIDER_PREFIX) && toolId !== "api_assets";
}

export type ApiAuthScheme = "bearer" | "x_api_key" | "custom_header";

export interface ApiManualModelEntry {
  id: string;
  displayName?: string;
  vendorWireId?: string;
  contextWindow?: number;
  maxOutputTokens?: number;
}

export interface ApiProviderRecord {
  id: string;
  name: string;
  presetId?: string;
  baseUrl: string;
  wireProtocol: WireProtocolKind;
  authScheme: ApiAuthScheme;
  authHeaderName?: string;
  extraHeaders: Record<string, string>;
  modelsPath?: string;
  manualModels: ApiManualModelEntry[];
  allowLanHttp: boolean;
  accentColor?: string;
  icon?: string;
  enabled: boolean;
  lastTestStatus?: string;
  lastTestLatencyMs?: number;
  lastTestError?: string;
  lastTestedAt?: string;
  createdAt: string;
  updatedAt: string;
}

export interface SaveApiProviderInput {
  id?: string;
  name: string;
  presetId?: string;
  baseUrl: string;
  wireProtocol: WireProtocolKind;
  authScheme: ApiAuthScheme;
  authHeaderName?: string;
  extraHeaders: Record<string, string>;
  modelsPath?: string;
  manualModels: ApiManualModelEntry[];
  allowLanHttp: boolean;
  accentColor?: string;
  icon?: string;
  enabled?: boolean;
  initialApiKey?: string;
  initialKeyLabel?: string;
}

export interface AddApiProviderKeyInput {
  providerId: string;
  label?: string;
  apiKey: string;
}

export interface UpdateApiProviderKeyInput {
  accountId: string;
  label?: string;
  apiKey?: string;
}

export interface ApiProviderTestInput {
  providerId?: string;
  accountId?: string;
  baseUrl: string;
  wireProtocol: WireProtocolKind;
  authScheme: ApiAuthScheme;
  authHeaderName?: string;
  extraHeaders: Record<string, string>;
  modelsPath?: string;
  allowLanHttp: boolean;
  apiKey?: string;
  probeModel?: string;
}

export interface ApiProviderTestResult {
  ok: boolean;
  latencyMs: number;
  discoveredModels: UpstreamModelOption[];
  modelCount: number;
  endpointPreview: string;
  accountId?: string;
  inferenceVerified?: boolean;
  /** 上游明确拒绝该 Key（鉴权/计费），后端据此决定是否降级账号状态 */
  credentialRejected?: boolean;
  httpStatus?: number;
  error?: string;
}

import { t } from "../i18n";

export type ApiProviderPresetCategory =
  | "international"
  | "china_official"
  | "coding_plan"
  | "aggregator"
  | "local_custom";

export const API_PROVIDER_PRESET_CATEGORIES: ReadonlyArray<{
  id: ApiProviderPresetCategory;
  label: string;
}> = [
  { id: "china_official", get label() { return t("api.category.chinaOfficial"); } },
  { id: "coding_plan", get label() { return t("api.category.codingPlan"); } },
  { id: "international", get label() { return t("api.category.international"); } },
  { id: "aggregator", get label() { return t("api.category.aggregator"); } },
  { id: "local_custom", get label() { return t("api.category.localCustom"); } },
];

const ENGLISH_CATEGORY_ORDER: readonly ApiProviderPresetCategory[] = [
  "international",
  "aggregator",
  "local_custom",
  "coding_plan",
  "china_official",
];

/**
 * Returns preset categories ordered by locale: English puts international/aggregator/local first,
 * while Chinese locales keep China official & coding plans at the front.
 */
export function getApiProviderPresetCategories(
  locale: string
): ReadonlyArray<{ id: ApiProviderPresetCategory; label: string }> {
  if (!locale.toLowerCase().startsWith("en")) {
    return API_PROVIDER_PRESET_CATEGORIES;
  }
  const byId = new Map(API_PROVIDER_PRESET_CATEGORIES.map((c) => [c.id, c]));
  return ENGLISH_CATEGORY_ORDER.map((id) => byId.get(id)!).filter(Boolean);
}

export interface ApiProviderPreset {
  id: string;
  name: string;
  category: ApiProviderPresetCategory;
  tagline: string;
  baseUrl: string;
  wireProtocol: WireProtocolKind;
  authScheme: ApiAuthScheme;
  authHeaderName?: string;
  modelsPath?: string;
  allowLanHttp?: boolean;
  allowEmptyKey?: boolean;
  accentColor: string;
  defaultModels: string[];
}

export const API_PROVIDER_PRESETS: readonly ApiProviderPreset[] = [
  // 国内官方
  {
    id: "deepseek",
    name: "DeepSeek",
    category: "china_official",
    get tagline() { return t("api.preset.deepseek.tagline"); },
    baseUrl: "https://api.deepseek.com",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#4d6bfe",
    defaultModels: ["deepseek-chat", "deepseek-reasoner"],
  },
  {
    id: "dashscope",
    get name() { return t("api.preset.dashscope.name"); },
    category: "china_official",
    get tagline() { return t("api.preset.dashscope.tagline"); },
    baseUrl: "https://dashscope.aliyuncs.com/compatible-mode/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#f97316",
    defaultModels: ["qwen3-coder-plus", "qwen-max", "qwq-plus"],
  },
  {
    id: "zhipu",
    get name() { return t("api.preset.zhipu.name"); },
    category: "china_official",
    get tagline() { return t("api.preset.zhipu.tagline"); },
    baseUrl: "https://open.bigmodel.cn/api/paas/v4",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#2563eb",
    defaultModels: ["glm-5", "glm-4.5", "glm-4.5-air"],
  },
  {
    id: "volcengine",
    get name() { return t("api.preset.volcengine.name"); },
    category: "china_official",
    get tagline() { return t("api.preset.volcengine.tagline"); },
    baseUrl: "https://ark.cn-beijing.volces.com/api/v3",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#0ea5e9",
    defaultModels: ["doubao-seed-2.1-pro", "deepseek-v3-250324"],
  },
  {
    id: "moonshot",
    name: "Moonshot Kimi",
    category: "china_official",
    get tagline() { return t("api.preset.moonshot.tagline"); },
    baseUrl: "https://api.moonshot.cn/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#14b8a6",
    defaultModels: ["kimi-k2.5", "kimi-k2-thinking", "moonshot-v1-128k"],
  },
  {
    id: "minimax_api",
    get name() { return t("api.preset.minimaxApi.name"); },
    category: "china_official",
    get tagline() { return t("api.preset.minimaxApi.tagline"); },
    baseUrl: "https://api.minimaxi.com/anthropic",
    wireProtocol: "anthropic_messages",
    authScheme: "x_api_key",
    accentColor: "#ec4899",
    defaultModels: ["MiniMax-M2.5", "MiniMax-M2.5-highspeed"],
  },
  {
    id: "hunyuan",
    get name() { return t("api.preset.hunyuan.name"); },
    category: "china_official",
    get tagline() { return t("api.preset.hunyuan.tagline"); },
    baseUrl: "https://api.hunyuan.cloud.tencent.com/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#0284c7",
    defaultModels: ["hunyuan-turbos-latest", "hunyuan-t1-latest"],
  },
  {
    id: "qianfan",
    get name() { return t("api.preset.qianfan.name"); },
    category: "china_official",
    get tagline() { return t("api.preset.qianfan.tagline"); },
    baseUrl: "https://qianfan.baidubce.com/v2",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#2932e1",
    defaultModels: ["ernie-4.5-turbo-128k", "deepseek-v3"],
  },
  {
    id: "stepfun",
    get name() { return t("api.preset.stepfun.name"); },
    category: "china_official",
    get tagline() { return t("api.preset.stepfun.tagline"); },
    baseUrl: "https://api.stepfun.com/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#06b6d4",
    defaultModels: ["step-2-16k", "step-1-flash"],
  },

  // Coding Plan（Anthropic / 专属编程订阅端点）
  {
    id: "zhipu_coding",
    get name() { return t("api.preset.zhipuCoding.name"); },
    category: "coding_plan",
    get tagline() { return t("api.preset.zhipuCoding.tagline"); },
    baseUrl: "https://open.bigmodel.cn/api/anthropic",
    wireProtocol: "anthropic_messages",
    authScheme: "x_api_key",
    accentColor: "#3b82f6",
    defaultModels: ["glm-5", "glm-4.5"],
  },
  {
    id: "dashscope_coding",
    get name() { return t("api.preset.dashscopeCoding.name"); },
    category: "coding_plan",
    get tagline() { return t("api.preset.dashscopeCoding.tagline"); },
    baseUrl: "https://dashscope.aliyuncs.com/apps/anthropic",
    wireProtocol: "anthropic_messages",
    authScheme: "x_api_key",
    accentColor: "#ea580c",
    defaultModels: ["qwen3-coder-plus", "qwen3-max"],
  },
  {
    id: "kimi_coding",
    name: "Kimi Coding",
    category: "coding_plan",
    get tagline() { return t("api.preset.kimiCoding.tagline"); },
    baseUrl: "https://api.kimi.com/coding",
    wireProtocol: "anthropic_messages",
    authScheme: "x_api_key",
    accentColor: "#0d9488",
    defaultModels: ["kimi-for-coding"],
  },
  {
    id: "volcengine_coding",
    get name() { return t("api.preset.volcengineCoding.name"); },
    category: "coding_plan",
    get tagline() { return t("api.preset.volcengineCoding.tagline"); },
    baseUrl: "https://ark.cn-beijing.volces.com/api/coding",
    wireProtocol: "anthropic_messages",
    authScheme: "x_api_key",
    accentColor: "#0369a1",
    defaultModels: ["doubao-seed-code", "deepseek-v3.2"],
  },
  {
    id: "deepseek_anthropic",
    name: "DeepSeek Anthropic",
    category: "coding_plan",
    get tagline() { return t("api.preset.deepseekAnthropic.tagline"); },
    baseUrl: "https://api.deepseek.com/anthropic",
    wireProtocol: "anthropic_messages",
    authScheme: "x_api_key",
    accentColor: "#4338ca",
    defaultModels: ["deepseek-chat", "deepseek-reasoner"],
  },

  // 国际官方
  {
    id: "openai",
    name: "OpenAI",
    category: "international",
    get tagline() { return t("api.preset.openai.tagline"); },
    baseUrl: "https://api.openai.com/v1",
    wireProtocol: "openai_responses",
    authScheme: "bearer",
    accentColor: "#10a37f",
    defaultModels: ["gpt-5.4", "gpt-5.4-mini", "o4-mini"],
  },
  {
    id: "anthropic",
    name: "Anthropic",
    category: "international",
    get tagline() { return t("api.preset.anthropic.tagline"); },
    baseUrl: "https://api.anthropic.com",
    wireProtocol: "anthropic_messages",
    authScheme: "x_api_key",
    accentColor: "#d97757",
    defaultModels: ["claude-sonnet-4-6", "claude-opus-4-6", "claude-haiku-4-5"],
  },
  {
    id: "gemini",
    name: "Google Gemini",
    category: "international",
    get tagline() { return t("api.preset.gemini.tagline"); },
    baseUrl: "https://generativelanguage.googleapis.com/v1beta/openai",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#4285f4",
    defaultModels: ["gemini-2.5-pro", "gemini-2.5-flash"],
  },
  {
    id: "xai",
    name: "xAI Grok",
    category: "international",
    get tagline() { return t("api.preset.xai.tagline"); },
    baseUrl: "https://api.x.ai/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#18181b",
    defaultModels: ["grok-4", "grok-3-mini"],
  },
  {
    id: "groq",
    name: "Groq",
    category: "international",
    get tagline() { return t("api.preset.groq.tagline"); },
    baseUrl: "https://api.groq.com/openai/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#f55036",
    defaultModels: ["llama-3.3-70b-versatile", "qwen/qwen3-32b"],
  },
  {
    id: "mistral",
    name: "Mistral AI",
    category: "international",
    get tagline() { return t("api.preset.mistral.tagline"); },
    baseUrl: "https://api.mistral.ai/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#fa520f",
    defaultModels: ["mistral-large-latest", "codestral-latest"],
  },
  {
    id: "github_models",
    name: "GitHub Models",
    category: "international",
    get tagline() { return t("api.preset.githubModels.tagline"); },
    baseUrl: "https://models.github.ai/inference",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#24292f",
    defaultModels: ["openai/gpt-4.1", "anthropic/claude-3.7-sonnet"],
  },
  {
    id: "azure_openai",
    name: "Azure OpenAI",
    category: "international",
    get tagline() { return t("api.preset.azureOpenai.tagline"); },
    baseUrl: "https://YOUR_RESOURCE.openai.azure.com/openai/v1",
    wireProtocol: "openai_chat",
    authScheme: "custom_header",
    authHeaderName: "api-key",
    accentColor: "#0078d4",
    defaultModels: ["gpt-4o", "o4-mini"],
  },
  {
    id: "together",
    name: "Together AI",
    category: "international",
    get tagline() { return t("api.preset.together.tagline"); },
    baseUrl: "https://api.together.xyz/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#0f62fe",
    defaultModels: ["meta-llama/Llama-3.3-70B-Instruct-Turbo", "deepseek-ai/DeepSeek-V3"],
  },
  {
    id: "fireworks",
    name: "Fireworks AI",
    category: "international",
    get tagline() { return t("api.preset.fireworks.tagline"); },
    baseUrl: "https://api.fireworks.ai/inference/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#7c3aed",
    defaultModels: ["accounts/fireworks/models/deepseek-v3", "accounts/fireworks/models/qwen3-235b-a22b"],
  },
  {
    id: "cerebras",
    name: "Cerebras",
    category: "international",
    get tagline() { return t("api.preset.cerebras.tagline"); },
    baseUrl: "https://api.cerebras.ai/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#ea580c",
    defaultModels: ["llama-3.3-70b", "qwen-3-32b"],
  },
  {
    id: "nvidia_nim",
    name: "NVIDIA NIM",
    category: "international",
    get tagline() { return t("api.preset.nvidiaNim.tagline"); },
    baseUrl: "https://integrate.api.nvidia.com/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#76b900",
    defaultModels: ["meta/llama-3.3-70b-instruct", "deepseek-ai/deepseek-r1"],
  },
  {
    id: "perplexity",
    name: "Perplexity",
    category: "international",
    get tagline() { return t("api.preset.perplexity.tagline"); },
    baseUrl: "https://api.perplexity.ai",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#20808d",
    defaultModels: ["sonar-pro", "sonar-reasoning-pro"],
  },
  {
    id: "z_ai",
    name: "Z.ai (GLM Global)",
    category: "international",
    get tagline() { return t("api.preset.zAi.tagline"); },
    baseUrl: "https://api.z.ai/api/paas/v4",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#2563eb",
    defaultModels: ["glm-5", "glm-4.5", "glm-4.5-air"],
  },
  {
    id: "minimax_global",
    name: "MiniMax Global",
    category: "international",
    get tagline() { return t("api.preset.minimaxGlobal.tagline"); },
    baseUrl: "https://api.minimax.io/anthropic",
    wireProtocol: "anthropic_messages",
    authScheme: "x_api_key",
    accentColor: "#ec4899",
    defaultModels: ["MiniMax-M2.5", "MiniMax-M2.5-highspeed"],
  },
  {
    id: "moonshot_global",
    name: "Moonshot Global",
    category: "international",
    get tagline() { return t("api.preset.moonshotGlobal.tagline"); },
    baseUrl: "https://api.moonshot.ai/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#14b8a6",
    defaultModels: ["kimi-k2.5", "kimi-k2-thinking"],
  },
  {
    id: "dashscope_intl",
    name: "Alibaba Model Studio Intl",
    category: "international",
    get tagline() { return t("api.preset.dashscopeIntl.tagline"); },
    baseUrl: "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#f97316",
    defaultModels: ["qwen3-coder-plus", "qwen-max"],
  },
  {
    id: "deepinfra",
    name: "DeepInfra",
    category: "international",
    get tagline() { return t("api.preset.deepinfra.tagline"); },
    baseUrl: "https://api.deepinfra.com/v1/openai",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#6366f1",
    defaultModels: ["deepseek-ai/DeepSeek-V3", "Qwen/Qwen3-Coder-480B-A35B-Instruct"],
  },
  {
    id: "sambanova",
    name: "SambaNova",
    category: "international",
    get tagline() { return t("api.preset.sambanova.tagline"); },
    baseUrl: "https://api.sambanova.ai/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#f97316",
    defaultModels: ["Meta-Llama-3.3-70B-Instruct", "DeepSeek-R1"],
  },
  {
    id: "huggingface",
    name: "Hugging Face",
    category: "international",
    get tagline() { return t("api.preset.huggingface.tagline"); },
    baseUrl: "https://router.huggingface.co/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#eab308",
    defaultModels: ["Qwen/Qwen3-Coder-480B-A35B-Instruct", "deepseek-ai/DeepSeek-R1"],
  },

  // 聚合与中转
  {
    id: "openrouter",
    name: "OpenRouter",
    category: "aggregator",
    get tagline() { return t("api.preset.openrouter.tagline"); },
    baseUrl: "https://openrouter.ai/api/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#6366f1",
    defaultModels: ["anthropic/claude-sonnet-4.6", "openai/gpt-5.4", "deepseek/deepseek-r1"],
  },
  {
    id: "siliconflow",
    get name() { return t("api.preset.siliconflow.name"); },
    category: "aggregator",
    get tagline() { return t("api.preset.siliconflow.tagline"); },
    baseUrl: "https://api.siliconflow.cn/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#8b5cf6",
    defaultModels: ["deepseek-ai/DeepSeek-V3", "Qwen/Qwen3-Coder-480B-A35B-Instruct"],
  },
  {
    id: "new_api",
    name: "New-API / One-API",
    category: "aggregator",
    get tagline() { return t("api.preset.newApi.tagline"); },
    baseUrl: "https://your-relay.example.com/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#06b6d4",
    defaultModels: [],
  },
  {
    id: "ai302",
    name: "302.AI",
    category: "aggregator",
    get tagline() { return t("api.preset.ai302.tagline"); },
    baseUrl: "https://api.302.ai/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#8b5cf6",
    defaultModels: ["claude-sonnet-4-6", "gpt-5.4", "deepseek-chat"],
  },
  {
    id: "litellm",
    name: "LiteLLM Proxy",
    category: "aggregator",
    get tagline() { return t("api.preset.litellm.tagline"); },
    baseUrl: "http://127.0.0.1:4000/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    allowLanHttp: true,
    accentColor: "#0f766e",
    defaultModels: [],
  },

  // 本地 / 自定义
  {
    id: "ollama",
    name: "Ollama",
    category: "local_custom",
    get tagline() { return t("api.preset.ollama.tagline"); },
    baseUrl: "http://127.0.0.1:11434/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    allowLanHttp: true,
    allowEmptyKey: true,
    accentColor: "#71717a",
    defaultModels: ["qwen3-coder:30b", "deepseek-r1:14b"],
  },
  {
    id: "lmstudio",
    name: "LM Studio",
    category: "local_custom",
    get tagline() { return t("api.preset.lmstudio.tagline"); },
    baseUrl: "http://127.0.0.1:1234/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    allowLanHttp: true,
    allowEmptyKey: true,
    accentColor: "#4f46e5",
    defaultModels: [],
  },
  {
    id: "vllm",
    name: "vLLM / SGLang",
    category: "local_custom",
    get tagline() { return t("api.preset.vllm.tagline"); },
    baseUrl: "http://192.168.1.100:8000/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    allowLanHttp: true,
    allowEmptyKey: true,
    accentColor: "#0f766e",
    defaultModels: [],
  },
  {
    id: "custom",
    get name() { return t("api.preset.custom.name"); },
    category: "local_custom",
    get tagline() { return t("api.preset.custom.tagline"); },
    baseUrl: "https://api.openai.com/v1",
    wireProtocol: "openai_chat",
    authScheme: "bearer",
    accentColor: "#64748b",
    defaultModels: [],
  },
];

export function maskApiKeyPreview(key: string): string {
  const trimmed = key.trim();
  if (!trimmed) return "••••";
  if (trimmed.length > 10) {
    return `${trimmed.slice(0, 5)}•••${trimmed.slice(-4)}`;
  }
  if (trimmed.length > 4) {
    return `${trimmed.slice(0, 2)}•••${trimmed.slice(-2)}`;
  }
  return "••••";
}

export function buildUpstreamEndpointPreview(
  baseUrl: string,
  protocol: WireProtocolKind
): string {
  const trimmed = baseUrl.trim();
  if (!trimmed) return "";
  if (trimmed.endsWith("#")) {
    return trimmed.slice(0, -1).replace(/\/+$/, "");
  }
  const base = trimmed.replace(/\/+$/, "");
  const schemeIdx = base.indexOf("://");
  const rest = schemeIdx >= 0 ? base.slice(schemeIdx + 3) : base;
  const slashIdx = rest.indexOf("/");
  const pathPart = slashIdx >= 0 ? rest.slice(slashIdx + 1) : "";
  const hasVersion = pathPart
    .split("/")
    .some((seg) => /^v\d+/i.test(seg));
  const suffix =
    protocol === "anthropic_messages"
      ? "messages"
      : protocol === "openai_responses"
        ? "responses"
        : "chat/completions";
  return hasVersion ? `${base}/${suffix}` : `${base}/v1/${suffix}`;
}

export function protocolShortLabel(protocol: WireProtocolKind): string {
  switch (protocol) {
    case "anthropic_messages":
      return "Anthropic Messages";
    case "openai_responses":
      return "OpenAI Responses";
    case "openai_chat":
    default:
      return "OpenAI Chat";
  }
}

export interface ParsedApiKeyEntry {
  apiKey: string;
  label?: string;
}

/**
 * 解析多行批量输入的 API Key（支持 `别名: sk-...` 或每行纯 `sk-...`，自动按 Key 去重）。
 */
export function parseApiKeyLines(raw: string, fallbackLabel?: string): ParsedApiKeyEntry[] {
  const seen = new Set<string>();
  const out: ParsedApiKeyEntry[] = [];
  const baseLabel = fallbackLabel?.trim() || undefined;
  for (const rawLine of raw.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line) continue;
    let label = baseLabel;
    let apiKey = line;
    const colonIdx = line.indexOf(":");
    const fullColonIdx = line.indexOf("：");
    const sepIdx =
      colonIdx > 0 && (fullColonIdx < 0 || colonIdx < fullColonIdx) ? colonIdx : fullColonIdx;
    if (sepIdx > 0) {
      const candidateLabel = line.slice(0, sepIdx).trim();
      const candidateKey = line.slice(sepIdx + 1).trim();
      // 避免把 URL 或带冒号前缀误拆：只有右侧非空且左侧不含空白/斜杠才当作别名
      if (candidateKey && candidateLabel && !candidateLabel.includes("/")) {
        label = candidateLabel;
        apiKey = candidateKey;
      }
    }
    if (!apiKey || seen.has(apiKey)) continue;
    seen.add(apiKey);
    out.push({ apiKey, label });
  }
  return out;
}
