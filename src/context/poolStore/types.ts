import type {
  AccountPool,
  AgentBinding,
  AgentBindingOptions,
  GatewayRuntimeState,
  MemberTier,
  PoolMember,
  RoutingTraceItem,
  RunPoolSimulationInput,
  RunPoolSimulationResult,
  TargetAgentId,
  UpstreamAccountCandidate,
} from "../../types/pool";
import type { CatalogModelEntry } from "../../domain/poolDomain";

/** 内置默认方案 ID，与后端 `storage::pools::DEFAULT_PLAN_ID` 保持一致 */
export const DEFAULT_PLAN_ID = "pool-default";

export interface CreatePoolMemberInput {
  candidate: UpstreamAccountCandidate;
  supportedModels: string[];
  tier: MemberTier;
}

export interface CreatePoolInput {
  id?: string;
  name: string;
  description: string;
  sceneTag: string;
  strategy: AccountPool["strategy"];
  affinityMode: AccountPool["affinityMode"];
  skipActiveClientAccount: boolean;
  cooldownSeconds: number;
  autoRefreshOn401: boolean;
  fallbackApiKeyEnabled: boolean;
  members: CreatePoolMemberInput[];
  enabledModelIds?: string[];
}

export interface PoolPrototypeActions {
  refreshWorkspace: () => Promise<boolean>;
  refreshUpstreamModels: (opts?: { accountId?: string; toolId?: string }) => Promise<void>;
  /** TTL 感知的自动探测：只探测缓存已过期/缺失的账号，静默失败 */
  ensureUpstreamModels: (
    opts?: string | { accountId?: string; toolId?: string }
  ) => Promise<void>;
  toggleGateway: () => Promise<void>;
  updateGatewayPort: (port: number) => Promise<{
    ok: boolean;
    message?: string;
    runningDesktopAgentNames?: string[];
  }>;
  checkGatewayPort: (port: number) => Promise<{
    available: boolean;
    inUseBySelf: boolean;
    message: string;
  }>;
  restartRunningDesktopAgents: () => Promise<{
    restarted: string[];
    failed: string[];
    count: number;
  }>;
  toggleProxySimulation: () => void;
  deletePool: (poolId: string) => void;
  /** 人工维护某账号的模型目录（无实时探测能力的工具使用；传空数组即清空） */
  /** 一键套用该工具的内置推荐目录（source = preset，明确区别于实时探测） */
  applyAccountPresetModels: (accountId: string) => Promise<void>;
  /** 批量套用某工具全部（或指定）账号的内置推荐目录：单次 IPC + 单次工作区快照 + 汇总提示 */
  applyToolPresetModels: (toolId: string, accountIds?: string[]) => Promise<void>;
  updateAgentMountedPools: (
    agentId: TargetAgentId,
    mountedPoolIds: string[],
    nextDefaultModelKey?: string | null
  ) => void;
  setAgentDefaultModel: (agentId: TargetAgentId, modelKey: string) => void;
  unbindAgent: (agentId: TargetAgentId) => void;
  clearAgentWiring: (agentId: TargetAgentId, mode: "restore" | "force") => void;
  clearAllAgentWiring: (mode: "restore" | "force", stopGateway: boolean) => void;
  repairAgentDrift: (agentId: TargetAgentId) => Promise<boolean>;
  restartAgentClient: (agentId: TargetAgentId) => Promise<void>;
  toggleAgentOption: (agentId: TargetAgentId, key: keyof AgentBindingOptions) => void;
  detectAgentEnvironment: () => Promise<void>;
  refreshAgentRunning: () => void;
  /** 真机后端失败时返回 null（不把本地近似推演当权威结果展示）。 */
  runPoolSimulation: (input: RunPoolSimulationInput) => Promise<RunPoolSimulationResult | null>;
  /** 创建新的调度方案（空白方案或从现有方案克隆），可选直接绑定到指定 Agent */
  createRoutingPlan: (
    name: string,
    opts?: {
      description?: string;
      sourcePoolId?: string | null;
      bindToAgentId?: TargetAgentId | null;
    }
  ) => Promise<AccountPool | null>;
  /** 重命名调度方案（可选更新简介） */
  renameRoutingPlan: (poolId: string, name: string, description?: string) => void;
  /** 将指定 Agent 绑定到某个调度方案，或传入 null 解绑（绝不清空任何方案） */
  bindAgentToPlan: (
    agentId: TargetAgentId,
    poolId: string | null,
    defaultModelKey?: string | null
  ) => void;
  /** 直接更新指定方案在某工具下启用的模型清单（扇出同步所有绑定 Agent） */
  setPlanToolModels: (
    poolId: string,
    toolId: string,
    modelIds: string[],
    opts?: { silent?: boolean; enableListed?: boolean }
  ) => void;
  /** 方案内一键全选指定工具的模型 */
  selectAllPlanToolModels: (poolId: string, toolId: string, filterModelIds?: string[]) => void;
  /** 方案内仅选免费 / 低倍率模型 */
  selectLowRatePlanToolModels: (poolId: string, toolId: string) => void;
  /** 方案内反选当前工具的模型 */
  invertPlanToolModels: (poolId: string, toolId: string, filterModelIds?: string[]) => void;
  /** 方案内清空指定工具已选模型 */
  clearPlanToolModels: (poolId: string, toolId: string) => void;
  /** 快速清空方案配置：models = 清空全部工具模型，all = 清空全部模型并重置账号调度配置 */
  clearPlanConfig: (poolId: string, scope: "models" | "all") => void;
  /** 方案内将某账号设为主号 */
  promotePlanToolPrimaryAccount: (poolId: string, toolId: string, accountId: string) => void;
  /** 方案内上移 / 下移某账号优先级 */
  reorderPlanToolAccount: (
    poolId: string,
    toolId: string,
    accountId: string,
    direction: "up" | "down"
  ) => void;
  /** 方案内开关某账号是否参与本工具自动切备 */
  togglePlanToolAccountEnabled: (poolId: string, toolId: string, accountId: string) => void;
  /** 方案内批量开启或仅保留主号 */
  setAllPlanToolAccountsEnabled: (
    poolId: string,
    toolId: string,
    mode: "all" | "primary_only"
  ) => void;
  /** 方案内按剩余额度从高到低重排 */
  sortPlanToolAccountsByQuota: (poolId: string, toolId: string) => void;
  /** 方案内修改策略 / 跳过客户端活跃账号 / 冷却时长 */
  updatePlanToolRoutingOptions: (
    poolId: string,
    toolId: string,
    patch: {
      strategy?: AccountPool["strategy"];
      skipActiveClientAccount?: boolean;
      cooldownSeconds?: number;
    }
  ) => void;
}

export interface PoolPrototypeGetters {
  getAgentToolModelOptions: (toolId: string) => CatalogModelEntry[];
  /** 返回所有当前绑定到指定方案的 Agent 列表 */
  getPlanBoundAgents: (poolId: string) => AgentBinding[];
  /** 直接读取指定方案在某工具下当前已勾选的模型列表（无前缀裸 ID） */
  getPlanToolEnabledModelIds: (poolId: string, toolId: string) => string[];
  /** 直接读取指定方案在某工具下的完整账号调度队列（按 priority 升序） */
  getPlanToolAccounts: (poolId: string, toolId: string) => PoolMember[];
  /** 统计指定方案在哪些工具下已启用至少 1 个模型 */
  getPlanConfiguredToolIds: (poolId: string) => string[];
}

export interface PoolPrototypeContextValue
  extends PoolPrototypeActions,
    PoolPrototypeGetters {
  isTauriRuntime: boolean;
  gateway: GatewayRuntimeState;
  pools: AccountPool[];
  candidates: UpstreamAccountCandidate[];
  /** 号池工作区是否已经结束首次读取（读取失败也会置 true，用于解除骨架态） */
  isWorkspaceReady: boolean;
  /** 是否成功取到过至少一份工作区快照：区分「读取失败导致的空」与「真实的空」 */
  hasWorkspaceSnapshot: boolean;
  agentBindings: AgentBinding[];
  traces: RoutingTraceItem[];
  isRefreshingModels: boolean;
  gatewayBusy: boolean;
  restartingAgentId: TargetAgentId | null;
  detectingAgents: boolean;
}

export interface PoolWorkspaceState {
  gateway: GatewayRuntimeState;
  pools: AccountPool[];
  candidates: UpstreamAccountCandidate[];
  agentBindings: AgentBinding[];
  traces: RoutingTraceItem[];
  /** toolId → 后端 `tool_display_name`；暴露模型的厂商名以它为准，缺失时回退品牌元数据。 */
  toolDisplayNames?: Record<string, string>;
}

/** 单个账号的模型探测结果（后端如实上报，区分实时/回退/失败） */
export interface UpstreamModelProbeItem {
  accountId: string;
  toolId: string;
  /** live = 本次实时探测成功；cache = 本机二级目录；catalog = 静态兜底 */
  source: string;
  modelCount: number;
  error?: string | null;
}

/** 「刷新真实模型」返回体：必须能区分「真探测到了」与「回退到静态目录」 */
export interface RefreshUpstreamModelsResult {
  workspace: PoolWorkspaceState;
  probedCount: number;
  liveCount: number;
  fallbackCount: number;
  failedCount: number;
  /** 匹配到但没有可用凭据、无法探测的账号数 */
  noCredentialCount: number;
  items: UpstreamModelProbeItem[];
}

/** TTL 感知的自动探测返回体 */
export interface EnsureUpstreamModelsResult {
  probedCount: number;
  /** 因 live 缓存仍然新鲜而跳过探测的账号数 */
  skippedCount: number;
  /** 缺少可用凭据、无法探测的账号数 */
  noCredentialCount: number;
  liveCount: number;
  fallbackCount: number;
  failedCount: number;
}

export interface PoolGatewayState {
  gateway: GatewayRuntimeState;
}

export interface PoolGatewayBusyState {
  gatewayBusy: boolean;
}

export interface PoolPoolsState {
  pools: AccountPool[];
}

export interface PoolCandidatesState {
  candidates: UpstreamAccountCandidate[];
}

export interface PoolWorkspaceStatusState {
  isWorkspaceReady: boolean;
  hasWorkspaceSnapshot: boolean;
}

export interface PoolModelRefreshState {
  isRefreshingModels: boolean;
}

export interface PoolBindingsState {
  agentBindings: AgentBinding[];
}

export interface PoolAgentActivityState {
  restartingAgentId: TargetAgentId | null;
  detectingAgents: boolean;
}

export interface PoolTracesState {
  traces: RoutingTraceItem[];
}
