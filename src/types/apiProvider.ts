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
  baseUrl: string;
  wireProtocol: WireProtocolKind;
  authScheme: ApiAuthScheme;
  authHeaderName?: string;
  extraHeaders: Record<string, string>;
  modelsPath?: string;
  allowLanHttp: boolean;
  apiKey?: string;
}

export interface ApiProviderTestResult {
  ok: boolean;
  latencyMs: number;
  discoveredModels: UpstreamModelOption[];
  modelCount: number;
  endpointPreview: string;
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
