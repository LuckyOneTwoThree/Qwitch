export type PoolStrategy = "quota_first" | "drain" | "order" | "round_robin";

export type AffinityMode = "auto_cache" | "session" | "turn" | "off";

export type UpstreamChannel = "rust_native" | "opencode_bridge" | "api_key";

export type BuiltinAgentId =
  | "codex_desktop"
  | "claude_code"
  | "claude_desktop"
  | "dsh"
  | "opencode"
  | "mimo"
  | "minimax_code"
  | "zcode"
  | "hermes";
export type TargetAgentId = BuiltinAgentId | (string & {});

/**
 * `paused_empty_plan`：已绑定方案，但方案当前没有任何可用模型。
 * 后端在这种情况下会主动还原 Agent 原始配置并保留绑定（等方案恢复模型后自动接回），
 * 因此它不是「配置漂移」，UI 不应提示用户去修复。
 */
export type AgentBindingStatus =
  | "bound"
  | "drifted"
  | "unbound"
  | "needs_restart"
  | "paused_empty_plan";

export type WireProtocolKind = "openai_chat" | "anthropic_messages" | "openai_responses";

export type CodeArtsAuthMode = "client_readonly" | "isolated_oauth";

export type MemberTier = "t1_primary" | "t2_backup" | "t3_fallback";

export interface PoolModelPolicy {
  modelId: string;
  enabled: boolean;
  /** null 表示严格锁定该模型，绝不静默切换；非 null 为显式指定的兜底降级模型 */
  fallbackModelId: string | null;
  claudeAliasId?: string;
  /** 池子级默认思考档；null/undefined 表示跟随客户端 */
  defaultThinking?: "off" | "auto" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | null;
}

export interface PoolMember {
  id: string;
  accountId: string;
  toolId: string;
  label: string;
  uidMasked: string;
  /** 该账号在当前号池内开放参与调度的模型列表（支持多选） */
  supportedModels: string[];
  /** 跨工具调度梯队：T1 主力 -> T2 备选 -> T3 付费兜底 */
  tier: MemberTier;
  channel: UpstreamChannel;
  enabled: boolean;
  priority: number;
  quotaPercent: number;
  quotaText: string;
  /** 结构化额度文案；缺省时回退 quotaText */
  quotaTextKey?: string;
  quotaTextParams?: Record<string, string>;
  /** 同工具内可比的排序值：有总量时=剩余百分比，余额型时为绝对剩余 */
  quotaSortValue?: number;
  cooldownUntilMs?: number;
  isActiveOnClient?: boolean;
  accountStatus?: "active" | "expired" | "risk_paused" | "disabled";
  codeArtsMode?: CodeArtsAuthMode;
  lastLatencyMs?: number;
}

export interface AccountPool {
  id: string;
  slug: string;
  name: string;
  description: string;
  sceneTag: string;
  enabled: boolean;
  strategy: PoolStrategy;
  affinityMode: AffinityMode;
  skipActiveClientAccount: boolean;
  cooldownSeconds: number;
  autoRefreshOn401: boolean;
  fallbackApiKeyEnabled: boolean;
  modelPolicies: PoolModelPolicy[];
  members: PoolMember[];
  todayRequests: number;
  todayFailovers: number;
  cacheHitRate: number;
  createdAt: string;
}

export interface AgentBindingOptions {
  claudeIsolatedTwin?: boolean;
  codexPreserveTable?: boolean;
  dshDualCredsWritten?: boolean;
  opencodeSchemaVersion?: "v1" | "v2";
}

export interface AgentBinding {
  agentId: TargetAgentId;
  name: string;
  subtitle: string;
  protocol: WireProtocolKind;
  configPath: string;
  installed: boolean;
  /** 目标桌面应用当前是否在运行（决定按钮显示「启动」还是「重启」） */
  running: boolean;
  version: string;
  status: AgentBindingStatus;
  /** 1 个 Agent 支持同时挂载多个组合号池（如 Coding 池 + 推理池） */
  mountedPoolIds: string[];
  /** 当前设为默认的模型标识：`${poolId}::${modelId}` */
  defaultModelKey: string | null;
  driftReason?: string;
  proxyWarning?: string;
  restartHint?: string;
  lastHitAt?: string;
  options: AgentBindingOptions;
  gatewayToken?: string;
  /** 网关地址/端口变化后是否需要重启客户端才能生效（由后端按入口能力下发）。 */
  requiresRestartOnGatewayChange?: boolean;
  beforeSnippet: string;
  afterSnippet: string;
}

export interface AgentExposedModel {
  key: string;
  poolId: string;
  poolName: string;
  modelId: string;
  displayName: string;
  wireModelId: string;
  isClaudeDisguised: boolean;
  accountCount: number;
  healthyAccountCount: number;
  tierSummary: string;
  isDefault: boolean;
  collision: boolean;
}

export interface RoutingAttempt {
  accountLabel: string;
  toolId: string;
  model: string;
  tier?: MemberTier;
  outcome: "ok" | "429_cooldown" | "401_refreshed" | "auth_expired" | "skipped_active" | "skipped_incompatible" | "http_error" | "follow_up";
  latencyMs: number | null;
  detail: string;
}

export interface RoutingTraceItem {
  id: string;
  timestamp: string;
  agentId: TargetAgentId;
  poolId: string;
  poolName: string;
  incomingProtocol: WireProtocolKind;
  upstreamProtocol: WireProtocolKind;
  requestedModel: string;
  finalAccountLabel: string;
  finalAccountId?: string;
  finalToolId: string;
  finalModel: string;
  status: "success" | "failover_success" | "failed";
  cacheAffinityHit: boolean;
  ttftMs: number;
  totalTokens: number;
  inputTokens?: number;
  outputTokens?: number;
  cacheReadTokens?: number;
  cacheWriteTokens?: number;
  reasoningTokens?: number;
  durationMs?: number;
  usageSource?: "measured" | "estimated" | "unmeasured";
  attempts: RoutingAttempt[];
}

export interface GatewayRuntimeState {
  running: boolean;
  host: string;
  port: number;
  bridgeRuntime: "bun_ready" | "node_ready" | "missing";
  bridgeVersion: string;
  globalProxyDetected: boolean;
}

export interface ContextWindowTier {
  key: string;
  label: string;
  tokens: number;
}

export interface UpstreamModelOption {
  id: string;
  displayName: string;
  vendorWireId: string;
  creditMultiplier?: number;
  isFree?: boolean;
  /** 上下文窗口（tokens）；null/undefined 表示未知（不猜） */
  contextWindow?: number;
  /** 单次最大输出 tokens；未知则不显示 */
  maxOutputTokens?: number;
  /** 多档位上下文窗口（如 Trae dev/max 档位） */
  contextWindowTiers?: ContextWindowTier[];
  /** 上下文窗口来源（"live" | "manual" | "preset" | "meta"） */
  contextSource?: string;
  family: string;
  source: string;
}

export interface UpstreamAccountCandidate {
  accountId: string;
  toolId: string;
  label: string;
  uidMasked: string;
  channel: UpstreamChannel;
  defaultModels: string[];
  modelOptions?: UpstreamModelOption[];
  defaultTier: MemberTier;
  quotaPercent: number;
  quotaText: string;
  quotaTextKey?: string;
  quotaTextParams?: Record<string, string>;
  quotaSortValue?: number;
  isActiveOnClient?: boolean;
  accountStatus: "active" | "expired" | "risk_paused" | "disabled";
  codeArtsMode?: CodeArtsAuthMode;
}

export interface PoolSceneTemplate {
  id: string;
  title: string;
  sceneTag: string;
  description: string;
  defaultName: string;
  strategy: PoolStrategy;
  affinityMode: AffinityMode;
  skipActiveClientAccount: boolean;
  cooldownSeconds: number;
  autoRefreshOn401: boolean;
  fallbackApiKeyEnabled: boolean;
  recommendedTools: string[];
}

export interface RunPoolSimulationInput {
  agentId: TargetAgentId;
  poolId: string;
  modelId: string;
  prompt: string;
  failureMode: "none" | "429_first" | "401_refresh";
  sessionKey?: string;
}

export interface RunPoolSimulationResult {
  trace: RoutingTraceItem;
  cooledMemberId?: string;
}

export interface TrayNavigateTarget {
  nav?: "all" | "api_assets" | "agents" | "routing" | "logs" | "settings" | (string & {});
  agentId?: TargetAgentId;
  settingsTab?: "general" | "automation" | "clients" | "plugins" | "about";
}
