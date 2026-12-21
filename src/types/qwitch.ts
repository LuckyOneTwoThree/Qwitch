export type BuiltinToolId =
  | "trae"
  | "trae_cn"
  | "workbuddy"
  | "workbuddy_ai"
  | "qoder"
  | "qoder_cn"
  | "minimax_code_cn"
  | "lobsterai"
  | "doubaowork"
  | "codearts"
  | "codex_sub"
  | "github_copilot"
  | "claude_sub";
export type ToolId = BuiltinToolId | (string & {});

export type AuthMethod = "webview_oauth" | "local_import" | "token_paste";

export type AccountStatus = "active" | "expired" | "risk_paused" | "disabled";

export type ClaimStatus = "unknown" | "available" | "claimed" | "unsupported";

export type UnifiedErrorCode =
  | "AUTH_EXPIRED"
  | "RISK_TRIGGERED"
  | "RATE_LIMITED"
  | "DEVICE_DAILY_LIMIT_REACHED"
  | "NETWORK_ERROR"
  | "CLIENT_RUNNING"
  | "CLIENT_NOT_FOUND"
  | "UNSUPPORTED_CAPABILITY"
  | "INVALID_CREDENTIAL"
  | "INTERNAL_ERROR";

export interface AdapterCapabilities {
  authMethods: AuthMethod[];
  supportsQuotaQuery: boolean;
  supportsDailyClaim: boolean;
  supportsClientSwitch: boolean;
  claimRequiresClientSwitch?: boolean;
  supportsMultiInstance: boolean;
}

export interface AdapterManifest {
  id: ToolId;
  name: string;
  version: string;
  isBuiltin: boolean;
  capabilities: AdapterCapabilities;
}

export interface QuotaBucket {
  key: string;
  label: string;
  used: number;
  total: number;
  remaining: number;
  unit: string;
  resetAt?: string;
  /**
   * 服务端是否给出了可信「总量」。缺省视为 true。
   * LobsterAI 的跨池积分、豆包的纯百分比桶只有剩余/水位，没有可观测总量，
   * 这类桶不画百分比进度条，避免出现「361 / 661 · 55%」这种假读数。
   */
  hasTotal?: boolean;
}

export interface QuotaSnapshot {
  planName?: string;
  claimStatus: ClaimStatus;
  buckets: QuotaBucket[];
  fetchedAt: string;
}

/** 纯 HTTP 单账号领取结果（不切号、不启动客户端）。 */
export interface AccountSummary {
  id: string;
  toolId: ToolId;
  label: string;
  /** 自动标签的词典键；为空表示自定义备注。 */
  labelKey?: string;
  /** 自动标签参数（JSON 字符串，如 {"tool":"workbuddy"}）。 */
  labelParams?: string;
  accountName?: string;
  uidMasked: string;
  emailMasked?: string;
  status: AccountStatus;
  isActiveOnClient: boolean;
  hasLocalSnapshot?: boolean;
  hasApiToken?: boolean;
  deviceIdMasked?: string;
  deviceType?: string;
  latestQuota?: QuotaSnapshot;
  lastClaimedAt?: string;
  credentialExpiresAt?: string;
  renewalMode?: "auto_refresh" | "cookie_keepalive" | "client_sync" | "manual";
  updatedAt: string;
}

export interface ClientHostStatus {
  toolId: ToolId;
  executablePath?: string;
  /** 自动发现但尚未通过信任校验的候选 exe（如安装在非默认目录），仅用于界面提示 */
  detectedUntrustedPath?: string;
  configDir?: string;
  isRunning: boolean;
  /** 三态探测结果：探测手段不可用（ps/pgrep 均被拦截）时为 unknown。
   *  `isRunning` 是它的保守视图（unknown 按运行中处理），判断展示文案请用本字段 */
  runningState?: "running" | "stopped" | "unknown";
}

export interface LocalAccountPreview {
  toolId: ToolId;
  uidMasked: string;
  displayName?: string;
  isFallbackUid: boolean;
  matchesTarget: boolean;
  matchedAccountId?: string;
  matchedAccountLabel?: string;
}

export interface AppUpdateInfo {
  currentVersion: string;
  latestVersion: string;
  updateAvailable: boolean;
  releaseUrl: string;
  releaseNotes: string;
  publishedAt?: string;
  assetName?: string;
  assetUrl?: string;
  assetSize?: number;
  checksumsUrl?: string;
  strategy: "windows_installer" | "macos_dmg" | "manual";
  platformLabel: string;
  /** 后端判定「标签只是当前平台占位」；为 true 时前端应展示本地化的「当前平台」。 */
  platformLabelIsCurrent?: boolean;
  canAutoInstall: boolean;
  hint: string;
}

export interface CapsuleWindowPos {
  x: number;
  y: number;
  edgeDocked?: string | null;
  monitorName?: string | null;
}

export type CockpitHealthLevel = "idle" | "ok" | "warn" | "critical" | "error";

export interface CockpitPlanOption {
  poolId: string;
  poolName: string;
  enabled: boolean;
  hasInFlight: boolean;
  lastTrafficMs?: number | null;
}

export interface QuickSwitchCandidate {
  accountId: string;
  toolId: string;
  label: string;
  tier: "t1_primary" | "t2_backup" | "t3_fallback";
  hasTotal: boolean;
  remainingPercent?: number | null;
  quotaText: string;
  resetAt?: string | null;
}

export interface BottleneckSummary {
  poolId?: string | null;
  poolName?: string | null;
  modelId?: string | null;
  accountId: string;
  toolId: string;
  accountLabel: string;
  bucketKey?: string | null;
  bucketLabel?: string | null;
  hasTotal: boolean;
  remainingPercent?: number | null;
  quotaText: string;
  resetAt?: string | null;
  fetchedAt?: string | null;
  consecutiveFailures: number;
  cooldownUntilMs?: number | null;
  sameModelAlternatives: QuickSwitchCandidate[];
}

export interface ManualRouteOverrideDto {
  poolId: string;
  modelId: string;
  pinnedAccountId: string;
  pinnedAccountLabel: string;
  pinnedToolId: string;
  previousAccountId: string;
  previousAccountLabel: string;
  pinnedAtMs: number;
  previousResetAtAtSwitch?: string | null;
  previousRecovered: boolean;
  recoveryReason?: string | null;
  effective: boolean;
}

export interface InFlightRequestSummary {
  requestId: string;
  agentId: string;
  agentName?: string;
  poolId: string;
  model: string;
  accountId: string;
  accountLabel: string;
  toolId: string;
  startedAtMs: number;
}

export interface MiniAccountItem {
  accountId: string;
  toolId: string;
  label: string;
  status: AccountStatus;
  hasTotal: boolean;
  remainingPercent?: number | null;
  quotaText: string;
  resetAt?: string | null;
  fetchedAt?: string | null;
  claimStatus: ClaimStatus;
  poolIds?: string[];
}

export interface ConnectedAgentSummary {
  agentId: string;
  agentName: string;
  status: "in_flight" | "paused" | "drifted" | "active" | "idle";
  paused: boolean;
  inFlightCount: number;
  mountedPoolIds: string[];
  activePoolId?: string | null;
  activePoolName?: string | null;
  activeModelId?: string | null;
  activeAccountId?: string | null;
  activeAccountLabel?: string | null;
  activeToolId?: string | null;
  activeQuotaText?: string | null;
  activeRemainingPercent?: number | null;
  activeHasTotal: boolean;
  lastActiveMs?: number | null;
  lastOutputTps?: number | null;
  lastTtftMs?: number | null;
  clientRunning?: boolean;
  bottleneck?: BottleneckSummary | null;
}

export interface CockpitAlertDto {
  id: string;
  kind: "low_quota" | "recovery" | "upstream_error";
  dedupKey: string;
  poolId?: string | null;
  poolName?: string | null;
  modelId?: string | null;
  accountId: string;
  toolId: string;
  accountLabel: string;
  bucketLabel?: string | null;
  remainingPercent?: number | null;
  quotaText: string;
  resetAt?: string | null;
  fetchedAt?: string | null;
  recommendedAccountId?: string | null;
  recommendedAccountLabel?: string | null;
  previousAccountId?: string | null;
  previousAccountLabel?: string | null;
  recoveryReason?: string | null;
  createdAtMs: number;
}

export interface CockpitSnapshot {
  healthLevel: CockpitHealthLevel;
  gatewayRunning?: boolean;
  gatewayPort?: number;
  connectedAgents?: ConnectedAgentSummary[];
  selectedPoolId?: string | null;
  selectedAgentId?: string | null;
  availablePlans: CockpitPlanOption[];
  bottleneck?: BottleneckSummary | null;
  activeOverrides: ManualRouteOverrideDto[];
  inFlightRequests: InFlightRequestSummary[];
  pausedAgents: string[];
  miniAccounts: MiniAccountItem[];
  activeAlerts: CockpitAlertDto[];
  generatedAtMs: number;
}

export interface AppSettings {
  jitterMinMs: number;
  jitterMaxMs: number;
  theme: "light" | "dark" | "system";
  locale?: "system" | "zh-CN" | "zh-TW" | "en";
  customClientPaths: Record<string, string>;
  trustedClientPaths?: Record<string, string>;
  trustedClientPathHashes?: Record<string, string>;
  logArchiveAfterDays?: number;
  logMaxActiveCount?: number;
  closeToTray?: boolean;
  launchAtLogin?: boolean;
  launchAtLoginWarning?: string | null;
  startMinimized?: boolean;
  autoRefreshOnStartup?: boolean;
  autoRefreshIntervalMinutes?: number;
  autoClaimDaily?: boolean;
  trustedAdapters?: string[];
  trustedAdapterHashes?: Record<string, string>;
  gatewayPort?: number;
  quotaAlertEnabled?: boolean;
  quotaAlertThresholdPercent?: number;
  quotaRecoveryAlertEnabled?: boolean;
  capsuleEnabled?: boolean;
  capsuleExcludeFromCapture?: boolean;
  capsulePinned?: boolean;
  capsulePosition?: CapsuleWindowPos | null;
}

export interface ProfileInspectResult {
  hasStorage: boolean;
  storagePath: string;
  deviceIdMasked?: string;
  sameAsLocal?: boolean;
}

export interface ExternalAdapterInfo {
  id: string;
  name: string;
  version: string;
  platforms: string[];
  trusted: boolean;
  reserved: boolean;
  contentHash: string;
  hashMismatch: boolean;
}

export type LogScope = "active" | "archived" | "all";

export interface ActionLogItem {
  id: number;
  accountId?: string;
  toolId: ToolId;
  actionType: "import" | "query" | "claim" | "switch" | "keepalive";
  resultStatus: "success" | "skipped" | "failed";
  errorCode?: UnifiedErrorCode;
  messageSanitized: string;
  /** 结构化渲染键；历史行没有，前端回落 messageSanitized。 */
  messageKey?: string;
  /** 与 messageKey 配套的 JSON 参数串。 */
  messageParams?: string;
  createdAt: string;
  archivedAt?: string;
}

export interface ActionLogStats {
  activeCount: number;
  archivedCount: number;
  failedActiveCount: number;
  noiseActiveCount: number;
}

export interface ActionLogCleanupRequest {
  scope?: LogScope;
  ids?: number[];
  olderThanDays?: number;
  actionType?: string;
  resultStatus?: string;
  redundantOnly?: boolean;
}

export interface ExportLogsResult {
  filePath: string;
  count: number;
  archivedCount: number;
}

export type ToastTone = "success" | "error" | "warning" | "info";

export interface ToastState {
  id: number;
  message: string;
  tone: ToastTone;
  durationMs?: number;
}

export type BatchActionType = "claim" | "refresh";

/** 批次进度摘要的结构化载荷（与 summaryText 并行下发，见 scheduler::BatchSummary）。 */
export interface BatchSummary {
  /** initializing / switch_cooldown / cold_switch_prep / switching / restoring / claim_done / cold_switch_claim_done / refresh_done */
  kind: string;
  /** switching 阶段的目标账号名（用户数据）。 */
  label?: string;
  succeeded?: number;
  skipped?: number;
  failed?: number;
  /** 因风控熔断中止的工具数。 */
  breakerTools?: number;
  /** 因设备日额度限制跳过的账号数。 */
  deviceLimitSkipped?: number;
  /** 冷切失败的账号数。 */
  switchFailed?: number;
}

export interface BatchProgressState {
  action?: BatchActionType;
  running: boolean;
  total: number;
  completed: number;
  currentLabel?: string;
  phase: "checking" | "claiming" | "jitter_wait" | "switching" | "restoring" | "done";
  jitterSeconds?: number;
  summaryText?: string;
  /** 结构化摘要；缺省（旧后端 / mock）时回退 summaryText。 */
  summary?: BatchSummary;
  outcome?: "success" | "failure" | "all-skipped";
}

export interface SwitchDialogState {
  account: AccountSummary | null;
  phase: "confirm" | "closing" | "writing" | "launching" | "done";
  isClientRunning?: boolean;
}
