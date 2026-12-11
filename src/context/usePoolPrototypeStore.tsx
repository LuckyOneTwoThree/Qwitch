import React, {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { t } from "../i18n";
import { localizeBackendError } from "../i18n/backendErrors";
import { splitModelTierId } from "../domain/modelMeta";
import { getToolBrandMeta } from "../domain/toolRegistry";
import type { ToastTone } from "../types/qwitch";
import {
  EMPTY_GUARD,
  consumeAllSelfEvents,
  markSelfEvent,
  type SelfEventGuard,
} from "./eventRefreshGuard";
import type {
  AccountPool,
  AgentBinding,
  AgentBindingOptions,
  GatewayRuntimeState,
  MemberTier,
  PoolMember,
  PoolModelPolicy,
  RoutingAttempt,
  RoutingTraceItem,
  RunPoolSimulationInput,
  RunPoolSimulationResult,
  TargetAgentId,
  UpstreamAccountCandidate,
  WireProtocolKind,
} from "../types/pool";
import {
  AVAILABLE_UPSTREAM_CANDIDATES,
  INITIAL_GATEWAY_STATE,
  INITIAL_POOLS,
  INITIAL_ROUTING_TRACES,
  MEMBER_TIER_META,
  UPSTREAM_MODEL_OPTIONS,
  buildAgentConfigSnippets,
  buildClaudeModelAlias,
  computeAgentExposedModels,
  createInitialAgentBindings,
  formatScopedModelId,
  getCatalogModelsForTool,
  makeDefaultModelKey,
  splitScopedModelId,
  syncPoolModelPolicies,
  type CatalogModelEntry,
} from "../data/mockPoolData";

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

export interface PoolPrototypeContextValue {
  isTauriRuntime: boolean;
  gateway: GatewayRuntimeState;
  pools: AccountPool[];
  selectedPoolId: string;
  setSelectedPoolId: (poolId: string) => void;
  candidates: UpstreamAccountCandidate[];
  /** 号池工作区是否已经取到过一次快照：区分「还在读」与「确实是空的」 */
  isWorkspaceReady: boolean;
  agentBindings: AgentBinding[];
  traces: RoutingTraceItem[];
  isRefreshingModels: boolean;
  refreshWorkspace: () => Promise<boolean>;
  refreshUpstreamModels: (accountId?: string) => Promise<void>;
  /** TTL 感知的自动探测：只探测缓存已过期/缺失的账号，静默失败 */
  ensureUpstreamModels: (accountId?: string) => Promise<void>;
  toggleGateway: () => Promise<void>;
  gatewayBusy: boolean;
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
  cycleBridgeRuntime: () => void;
  toggleProxySimulation: () => void;
  createPool: (input: CreatePoolInput) => AccountPool;
  updatePool: (poolId: string, patch: Partial<AccountPool>) => void;
  deletePool: (poolId: string) => void;
  togglePoolEnabled: (poolId: string) => void;
  reorderPoolMember: (poolId: string, memberId: string, direction: "up" | "down") => void;
  togglePoolMember: (poolId: string, memberId: string) => void;
  togglePoolMemberModel: (poolId: string, memberId: string, modelId: string) => void;
  updatePoolMemberTier: (poolId: string, memberId: string, tier: MemberTier) => void;
  togglePoolModelEnabled: (poolId: string, modelId: string) => void;
  setPoolModelFallback: (poolId: string, modelId: string, fallbackModelId: string | null) => void;
  setPoolModelThinking: (
    poolId: string,
    modelId: string,
    defaultThinking: PoolModelPolicy["defaultThinking"]
  ) => void;
  addMembersToPool: (poolId: string, members: CreatePoolMemberInput[]) => void;
  removePoolMember: (poolId: string, memberId: string) => void;
  injectMemberCooldown: (poolId: string, memberId: string) => void;
  clearMemberCooldown: (poolId: string, memberId: string) => void;
  authorizeCodeArtsIsolated: (accountId: string) => void;
  /** 人工维护某账号的模型目录（无实时探测能力的工具使用；传空数组即清空） */
  /** 一键套用该工具的内置推荐目录（source = preset，明确区别于实时探测） */
  applyAccountPresetModels: (accountId: string) => void;
  updateAgentMountedPools: (
    agentId: TargetAgentId,
    mountedPoolIds: string[],
    nextDefaultModelKey?: string | null
  ) => void;
  setAgentDefaultModel: (agentId: TargetAgentId, modelKey: string) => void;
  mountPoolToAgents: (poolId: string, agentIds: TargetAgentId[]) => void;
  unmountPoolFromAgent: (agentId: TargetAgentId, poolId: string) => void;
  unbindAgent: (agentId: TargetAgentId) => void;
  clearAgentWiring: (agentId: TargetAgentId, mode: "restore" | "force") => void;
  clearAllAgentWiring: (mode: "restore" | "force", stopGateway: boolean) => void;
  repairAgentDrift: (agentId: TargetAgentId) => Promise<boolean>;
  restartAgentClient: (agentId: TargetAgentId) => Promise<void>;
  restartingAgentId: TargetAgentId | null;
  toggleAgentOption: (agentId: TargetAgentId, key: keyof AgentBindingOptions) => void;
  detectAgentEnvironment: () => Promise<void>;
  detectingAgents: boolean;
  refreshAgentRunning: () => void;
  runPoolSimulation: (input: RunPoolSimulationInput) => Promise<RunPoolSimulationResult>;
  getAgentToolModelOptions: (toolId: string) => CatalogModelEntry[];
  getAgentToolEnabledModelIds: (agentId: TargetAgentId, toolId: string) => string[];
  getAgentToolAccounts: (agentId: TargetAgentId, toolId: string) => PoolMember[];
  getAgentPrimaryPool: (agentId: TargetAgentId) => AccountPool | null;
  setAgentToolModels: (
    agentId: TargetAgentId,
    toolId: string,
    modelIds: string[],
    opts?: { preferredDefaultModelId?: string | null; silent?: boolean }
  ) => void;
  selectAllAgentToolModels: (
    agentId: TargetAgentId,
    toolId: string,
    filterModelIds?: string[]
  ) => void;
  selectLowRateAgentToolModels: (agentId: TargetAgentId, toolId: string) => void;
  invertAgentToolModels: (
    agentId: TargetAgentId,
    toolId: string,
    scopeModelIds?: string[]
  ) => void;
  clearAgentToolModels: (agentId: TargetAgentId, toolId: string) => void;
  setAgentDefaultToolModel: (agentId: TargetAgentId, toolId: string, modelId: string) => void;
  promoteAgentToolPrimaryAccount: (
    agentId: TargetAgentId,
    toolId: string,
    accountId: string
  ) => void;
  reorderAgentToolAccount: (
    agentId: TargetAgentId,
    toolId: string,
    accountId: string,
    direction: "up" | "down"
  ) => void;
  toggleAgentToolAccountEnabled: (
    agentId: TargetAgentId,
    toolId: string,
    accountId: string
  ) => void;
  setAllAgentToolAccountsEnabled: (
    agentId: TargetAgentId,
    toolId: string,
    onlyPrimary: boolean
  ) => void;
  sortAgentToolAccountsByQuota: (agentId: TargetAgentId, toolId: string) => void;
  updateAgentToolRoutingOptions: (
    agentId: TargetAgentId,
    toolId: string,
    patch: {
      strategy?: AccountPool["strategy"];
      skipActiveClientAccount?: boolean;
      cooldownSeconds?: number;
    }
  ) => void;
  syncToolScheduleToAllAgents: (sourceAgentId: TargetAgentId, toolId: string) => void;
  /** 某个 Agent 已经有账号调度方案的订阅工具列表（专属号池里存在该工具的账号） */
  getAgentScheduledToolIds: (agentId: TargetAgentId) => string[];
  /**
   * 把源 Agent 在**全部订阅**上的账号顺位同步到其余已绑定 Agent，返回被同步的 Agent 数。
   * `includePoolPolicy` 为 true 时连整池策略 / 跳过客户端活跃号 / 冷却时间一起下发。
   */
  syncAllToolSchedulesToAllAgents: (
    sourceAgentId: TargetAgentId,
    opts?: { includePoolPolicy?: boolean }
  ) => number;
  /** 把一个 Agent 全部订阅的账号顺位复制给另一个 Agent，返回写入的方案数 */
  copyAgentAllToolSchedules: (fromAgentId: TargetAgentId, toAgentId: TargetAgentId) => number;
  /** 从另一 Agent 复制同一工具的模型方案（勾选集合 + 默认模型），返回实际复制的模型数 */
  copyAgentToolModelPlan: (
    fromAgentId: TargetAgentId,
    toAgentId: TargetAgentId,
    toolId: string,
    opts?: { silent?: boolean }
  ) => number;
  /** 把当前 Agent 的模型方案同步到其余全部 Agent（仅当前订阅），返回被同步的 Agent 数 */
  syncAgentToolModelPlanToAllAgents: (sourceAgentId: TargetAgentId, toolId: string) => number;
  /** 某个 Agent 已经配置过模型的订阅工具列表 */
  getAgentConfiguredToolIds: (agentId: TargetAgentId) => string[];
  /** 把一个 Agent 全部订阅的模型方案复制给另一个 Agent，返回复制的订阅数 */
  copyAgentAllToolModelPlans: (
    fromAgentId: TargetAgentId,
    toAgentId: TargetAgentId
  ) => number;
  /** 把当前 Agent 全部订阅的模型方案同步到其余全部 Agent，返回被同步的 Agent 数 */
  syncAllToolModelPlansToAllAgents: (sourceAgentId: TargetAgentId) => number;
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
  /** 返回所有当前绑定到指定方案的 Agent 列表 */
  getPlanBoundAgents: (poolId: string) => AgentBinding[];
  /** 直接读取指定方案在某工具下当前已勾选的模型列表（无前缀裸 ID） */
  getPlanToolEnabledModelIds: (poolId: string, toolId: string) => string[];
  /** 直接读取指定方案在某工具下的完整账号调度队列（按 priority 升序） */
  getPlanToolAccounts: (poolId: string, toolId: string) => PoolMember[];
  /** 统计指定方案在哪些工具下已启用至少 1 个模型 */
  getPlanConfiguredToolIds: (poolId: string) => string[];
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

interface PoolWorkspaceState {
  gateway: GatewayRuntimeState;
  pools: AccountPool[];
  candidates: UpstreamAccountCandidate[];
  agentBindings: AgentBinding[];
  traces: RoutingTraceItem[];
}

/** 单个账号的模型探测结果（后端如实上报，区分实时/回退/失败） */
interface UpstreamModelProbeItem {
  accountId: string;
  toolId: string;
  /** live = 本次实时探测成功；cache = 本机二级目录；catalog = 静态兜底 */
  source: string;
  modelCount: number;
  error?: string | null;
}

/** 「刷新真实模型」返回体：必须能区分「真探测到了」与「回退到静态目录」 */
interface RefreshUpstreamModelsResult {
  workspace: PoolWorkspaceState;
  probedCount: number;
  liveCount: number;
  fallbackCount: number;
  failedCount: number;
  items: UpstreamModelProbeItem[];
}

/** TTL 感知的自动探测返回体 */
interface EnsureUpstreamModelsResult {
  probedCount: number;
  /** 因 live 缓存仍然新鲜而跳过探测的账号数 */
  skippedCount: number;
  /** 缺少可用凭据、无法探测的账号数 */
  noCredentialCount: number;
  liveCount: number;
  fallbackCount: number;
  failedCount: number;
}

/**
 * 把探测结果翻译成一句**如实**的话。
 *
 * 历史实现无论探测成功与否都弹「已完成全部上游账号真实模型目录探测」
 * 的绿色成功提示——回退到静态目录也会被说成「真实模型目录」，
 * 用户据此以为目录已与上游对齐，实际上拿到的是本地兜底表。
 */
function describeProbeResult(result: RefreshUpstreamModelsResult, accountId?: string): string {
  const scope = accountId
    ? t("pool.probe.scopeAccount")
    : t("pool.probe.scopeAll");
  const { probedCount, failedCount, items } = result;
  if (probedCount === 0) {
    return t("pool.probe.noCredentials", { scope });
  }

  // 按真实来源分档，避免把「本机客户端目录」说成「实时探测」
  const liveCount = items.filter((i) => i.source === "live").length;
  const clientCount = items.filter((i) => i.source === "client").length;
  const cacheCount = items.filter((i) => i.source === "cache").length;
  const catalogCount = items.filter((i) => i.source === "catalog").length;
  const parts: string[] = [];
  if (liveCount > 0) parts.push(t("pool.probe.live", { count: liveCount }));
  if (clientCount > 0) parts.push(t("pool.probe.client", { count: clientCount }));
  if (cacheCount > 0) parts.push(t("pool.probe.cache", { count: cacheCount }));
  if (catalogCount > 0) parts.push(t("pool.probe.catalog", { count: catalogCount }));
  if (failedCount > 0) parts.push(t("pool.probe.failed", { count: failedCount }));

  const reasons = items
    .filter((i) => i.error)
    .slice(0, 3)
    .map((i) => t("pool.probe.reason", { tool: i.toolId, error: i.error ?? "" }));
  const detail =
    reasons.length > 0
      ? t("pool.probe.detail", {
          details: reasons.join(t("pool.probe.reasonSep")),
        })
      : "";
  return t("pool.probe.summary", {
    scope,
    parts: parts.join(t("pool.probe.listSep")),
    detail,
  });
}

/** 探测结果的提示色调：全部成功才给绿色，部分回退/失败一律降级。 */
function probeTone(result: RefreshUpstreamModelsResult): ToastTone {
  if (result.probedCount === 0) return "warning";
  if (result.failedCount === result.probedCount) return "error";
  const authoritative = result.items.filter(
    (i) => i.source === "live" || i.source === "client"
  ).length;
  if (authoritative === result.probedCount) return "success";
  return "warning";
}

const detectTauriRuntime = () =>
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

function safeRandomUuid(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  // 降级路径仍需产出**合法 UUID v4**：这些 id 会作为号池/成员/路由轨迹的持久化键，
  // 用 `Date.now()-Math.random()` 拼出的非 UUID 串一旦被后端或存储层校验就会失败。
  const bytes = new Uint8Array(16);
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    crypto.getRandomValues(bytes);
  } else {
    for (let i = 0; i < bytes.length; i += 1) {
      bytes[i] = Math.floor(Math.random() * 256);
    }
  }
  bytes[6] = (bytes[6] & 0x0f) | 0x40; // version 4
  bytes[8] = (bytes[8] & 0x3f) | 0x80; // variant 10
  const hex: string[] = [];
  for (let i = 0; i < bytes.length; i += 1) {
    hex.push(bytes[i].toString(16).padStart(2, "0"));
  }
  return (
    `${hex.slice(0, 4).join("")}-${hex.slice(4, 6).join("")}-${hex.slice(6, 8).join("")}-` +
    `${hex.slice(8, 10).join("")}-${hex.slice(10, 16).join("")}`
  );
}

const FALLBACK_EMPTY_POOL: AccountPool = {
  id: "fallback-empty-pool",
  slug: "fallback-empty-pool",
  get name() { return t("pool.label.unnamedPool"); },
  description: "",
  sceneTag: "",
  enabled: false,
  strategy: "order",
  affinityMode: "auto_cache",
  skipActiveClientAccount: true,
  cooldownSeconds: 60,
  autoRefreshOn401: true,
  fallbackApiKeyEnabled: false,
  modelPolicies: [],
  members: [],
  todayRequests: 0,
  todayFailovers: 0,
  cacheHitRate: 0,
  createdAt: "",
};

const FALLBACK_EMPTY_TRACE: RoutingTraceItem = {
  id: "fallback-empty-trace",
  timestamp: "",
  agentId: "dsh",
  poolId: "fallback-empty-pool",
  get poolName() { return t("pool.label.unnamedPool"); },
  incomingProtocol: "openai_chat",
  upstreamProtocol: "openai_chat",
  requestedModel: "",
  finalAccountLabel: "",
  finalToolId: "",
  finalModel: "",
  status: "failed",
  cacheAffinityHit: false,
  ttftMs: 0,
  totalTokens: 0,
  attempts: [],
};

const DEFAULT_FALLBACK_VALUE: PoolPrototypeContextValue = {
  isTauriRuntime: false,
  gateway: INITIAL_GATEWAY_STATE,
  pools: [],
  selectedPoolId: "",
  setSelectedPoolId: () => {},
  candidates: [],
  isWorkspaceReady: false,
  agentBindings: createInitialAgentBindings([], INITIAL_GATEWAY_STATE),
  traces: [],
  isRefreshingModels: false,
  refreshWorkspace: async () => false,
  refreshUpstreamModels: async () => {},
  ensureUpstreamModels: async () => {},
  toggleGateway: async () => {},
  gatewayBusy: false,
  updateGatewayPort: async () => ({ ok: false, message: t("pool.label.previewUnsupported") }),
  checkGatewayPort: async () => ({
    available: true,
    inUseBySelf: false,
    message: t("pool.toast.previewSkipCheck"),
  }),
  restartRunningDesktopAgents: async () => ({ restarted: [], failed: [], count: 0 }),
  cycleBridgeRuntime: () => {},
  toggleProxySimulation: () => {},
  createPool: () => FALLBACK_EMPTY_POOL,
  updatePool: () => {},
  deletePool: () => {},
  togglePoolEnabled: () => {},
  reorderPoolMember: () => {},
  togglePoolMember: () => {},
  togglePoolMemberModel: () => {},
  updatePoolMemberTier: () => {},
  togglePoolModelEnabled: () => {},
  setPoolModelFallback: () => {},
  setPoolModelThinking: () => {},
  addMembersToPool: () => {},
  removePoolMember: () => {},
  injectMemberCooldown: () => {},
  clearMemberCooldown: () => {},
  authorizeCodeArtsIsolated: () => {},
  applyAccountPresetModels: () => {},
  updateAgentMountedPools: () => {},
  setAgentDefaultModel: () => {},
  mountPoolToAgents: () => {},
  unmountPoolFromAgent: () => {},
  unbindAgent: () => {},
  clearAgentWiring: () => {},
  clearAllAgentWiring: () => {},
  repairAgentDrift: async () => true,
  restartAgentClient: async () => {},
  restartingAgentId: null,
  toggleAgentOption: () => {},
  detectAgentEnvironment: async () => {},
  detectingAgents: false,
  refreshAgentRunning: () => {},
  runPoolSimulation: async () => ({
    trace: FALLBACK_EMPTY_TRACE,
  }),
  getAgentToolModelOptions: (toolId: string) =>
    getCatalogModelsForTool(toolId, AVAILABLE_UPSTREAM_CANDIDATES),
  getAgentToolEnabledModelIds: () => [],
  getAgentToolAccounts: () => [],
  getAgentPrimaryPool: () => null,
  setAgentToolModels: () => {},
  selectAllAgentToolModels: () => {},
  selectLowRateAgentToolModels: () => {},
  invertAgentToolModels: () => {},
  clearAgentToolModels: () => {},
  setAgentDefaultToolModel: () => {},
  promoteAgentToolPrimaryAccount: () => {},
  reorderAgentToolAccount: () => {},
  toggleAgentToolAccountEnabled: () => {},
  setAllAgentToolAccountsEnabled: () => {},
  sortAgentToolAccountsByQuota: () => {},
  updateAgentToolRoutingOptions: () => {},
  syncToolScheduleToAllAgents: () => {},
  getAgentScheduledToolIds: () => [],
  syncAllToolSchedulesToAllAgents: () => 0,
  copyAgentAllToolSchedules: () => 0,
  copyAgentToolModelPlan: () => 0,
  syncAgentToolModelPlanToAllAgents: () => 0,
  getAgentConfiguredToolIds: () => [],
  copyAgentAllToolModelPlans: () => 0,
  syncAllToolModelPlansToAllAgents: () => 0,
  createRoutingPlan: async () => null,
  renameRoutingPlan: () => {},
  bindAgentToPlan: () => {},
  getPlanBoundAgents: () => [],
  getPlanToolEnabledModelIds: () => [],
  getPlanToolAccounts: () => [],
  getPlanConfiguredToolIds: () => [],
  setPlanToolModels: () => {},
  selectAllPlanToolModels: () => {},
  selectLowRatePlanToolModels: () => {},
  invertPlanToolModels: () => {},
  clearPlanToolModels: () => {},
  clearPlanConfig: () => {},
  promotePlanToolPrimaryAccount: () => {},
  reorderPlanToolAccount: () => {},
  togglePlanToolAccountEnabled: () => {},
  setAllPlanToolAccountsEnabled: () => {},
  sortPlanToolAccountsByQuota: () => {},
  updatePlanToolRoutingOptions: () => {},
};

const PoolPrototypeContext = createContext<PoolPrototypeContextValue | null>(null);
const CooldownClockContext = createContext<number>(Date.now());

export function useCooldownNowMs(): number {
  return useContext(CooldownClockContext);
}

/** 勾选模型的合并窗口：窗口内同一 (agent, tool) 只下发一次写命令 */
const MODEL_WRITE_DEBOUNCE_MS = 250;

/** 一条账号调度方案（对应后端 update_agent_tool_schedule_batch_cmd 的一个条目） */
type AgentToolScheduleEntry = {
  toolId: string;
  orderedAccountIds: string[];
  enabledAccountIds: string[];
};

type PendingModelWrite = {
  kind?: "agent" | "plan";
  agentId?: TargetAgentId;
  poolId?: string;
  toolId: string;
  modelIds: string[];
  defaultModelKey: string | null;
  message: string;
  /** 批量操作（全部订阅）时不逐条弹 Toast，由调用方汇总成一条 */
  silent?: boolean;
  /** 显式单工具勾选时同步重新启用被禁用过的模型 */
  enableListed?: boolean;
};

/**
 * 把「某工具的模型方案」写进号池快照：成员开放模型 + 池级模型策略。
 *
 * 乐观更新（勾选即时生效）与「后端快照回流后重放未落库改动」必须用同一套逻辑，
 * 否则两处会算出不同的 supportedModels / modelPolicies。
 */
export function applyToolModelPlanToPool(
  pool: AccountPool,
  toolId: string,
  scopedModelIds: string[],
  enableListed = false
): AccountPool {
  const nextMembers = pool.members.map((m) =>
    m.toolId === toolId ? { ...m, supportedModels: scopedModelIds } : m
  );
  const existingPolicies = pool.modelPolicies.filter(
    (mp) => splitScopedModelId(mp.modelId).toolId !== toolId
  );
  const toolPolicies = scopedModelIds.map((scopedId) => {
    const prev = pool.modelPolicies.find((mp) => mp.modelId === scopedId);
    // 批量/同步写入时保留用户设置的 enabled；显式单工具勾选时允许重新启用。
    return prev
      ? enableListed
        ? { ...prev, enabled: true }
        : prev
      : {
          modelId: scopedId,
          enabled: true,
          fallbackModelId: null,
          claudeAliasId: buildClaudeModelAlias(pool.slug, scopedId),
        };
  });
  return {
    ...pool,
    members: nextMembers,
    modelPolicies: syncPoolModelPolicies(pool.slug, nextMembers, [
      ...existingPolicies,
      ...toolPolicies,
    ]),
  };
}

/**
 * 「改了某个 Agent 的模型方案」之后，这个 Agent 的绑定状态应该是什么。
 *
 * 只有一种情况不是 `bound`：客户端**正在运行**、且这类改动必须重启客户端才生效
 * （模型目录 / 网关地址写死在配置文件里，运行中的客户端不会重新读）。
 * 这种情况下必须如实标成「待重启生效」，否则用户会以为改动已经落地，
 * 而运行中的客户端还在用旧配置 —— 表现就是「勾了没反应」。
 *
 * 注意：**不能**因为原状态是 `drifted` 就一律判成 `bound`：
 * 「漂移已修复」和「需要重启才生效」是两件事。
 */
export function resolveBindingStatusAfterModelChange(
  binding: Pick<
    AgentBinding,
    "status" | "running" | "requiresRestartOnGatewayChange"
  >
): AgentBinding["status"] {
  const needsRestart =
    binding.running && binding.requiresRestartOnGatewayChange === true;
  // 旧实现里有一层「原状态是 drifted → 直接判 bound」的特判，
  // 那一层正是「改了模型却没提示要重启」的来源，已经去掉。
  return needsRestart ? "needs_restart" : "bound";
}

/**
 * 把「尚未落库」的模型勾选重放到后端快照上。
 *
 * 背景：模型勾选走 250ms 防抖，勾选后界面先做乐观更新，再延迟下发。
 * 这期间若发生一次 workspace 刷新（事件回流、模型探测回流、启动首刷…），
 * 后端快照会**整份**覆盖 pools/agentBindings，把还没落库的勾选抹掉。
 * 用户于是看到「勾了两个模型，实际只生效一个」——而且被抹掉的那次点击
 * 之后再也不会下发（后写覆盖先写，同 (agent,tool) 只留最后一次）。
 */
export function reapplyPendingModelWrites(
  pools: AccountPool[],
  bindings: AgentBinding[],
  pending: Map<string, PendingModelWrite>
): AccountPool[] {
  if (pending.size === 0) return pools;
  let out = pools;
  for (const write of pending.values()) {
    const poolId =
      write.kind === "plan"
        ? write.poolId
        : bindings.find((b) => b.agentId === write.agentId)?.mountedPoolIds?.[0];
    if (!poolId) continue;
    const scoped = write.modelIds.map((bare) => formatScopedModelId(write.toolId, bare));
    out = out.map((p) =>
      p.id === poolId
        ? applyToolModelPlanToPool(p, write.toolId, scoped, write.enableListed ?? false)
        : p
    );
  }
  return out;
}

function slugifyPoolName(name: string): string {
  const ascii = name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
  if (ascii.length >= 3) return ascii;
  return `pool-${Math.random().toString(36).slice(2, 7)}`;
}

function getAgentIncomingProtocol(agentId: TargetAgentId): WireProtocolKind {
  switch (agentId) {
    case "codex_desktop":
      return "openai_responses";
    case "claude_desktop":
      return "anthropic_messages";
    case "dsh":
    case "opencode":
    case "mimo":
      return "openai_chat";
    case "zcode":
      return "anthropic_messages";
    default:
      return "openai_chat";
  }
}

function getUpstreamModelProtocol(toolId: string, modelId: string): WireProtocolKind {
  const opts = UPSTREAM_MODEL_OPTIONS[toolId] ?? [];
  const found = opts.find((o) => o.id === modelId);
  if (found) return found.protocol;
  return toolId === "minimax_code_cn" ? "anthropic_messages" : "openai_chat";
}

function formatTimeHms(d: Date): string {
  return [d.getHours(), d.getMinutes(), d.getSeconds()]
    .map((n) => String(n).padStart(2, "0"))
    .join(":");
}

function resolveValidDefaultModelKey(
  agentId: TargetAgentId,
  mountedPoolIds: string[],
  preferredKey: string | null | undefined,
  allPools: AccountPool[]
): string | null {
  if (mountedPoolIds.length === 0) return null;
  const exposed = computeAgentExposedModels(
    { agentId, mountedPoolIds, defaultModelKey: preferredKey ?? null },
    allPools
  );
  if (exposed.length === 0) return null;
  if (preferredKey && exposed.some((e) => e.key === preferredKey)) {
    return preferredKey;
  }
  return exposed[0].key;
}

/**
 * 在同一梯队内排序：
 * - `quota_first`（同工具水位优先）：不同工具严守成员初始顺位，同工具多账号之间按剩余水位降序择优；
 * - `round_robin`：按请求计数轮转最高可用梯队；
 * - `drain` / `order`：严守优先级。
 */
function sortMembersInTier(
  tierMembers: PoolMember[],
  strategy: AccountPool["strategy"],
  todayRequests: number
): PoolMember[] {
  const byPriority = [...tierMembers].sort((a, b) => a.priority - b.priority);
  if (byPriority.length <= 1) return byPriority;

  if (strategy === "quota_first") {
    const firstPriorityByTool = new Map<string, number>();
    for (const m of byPriority) {
      if (!firstPriorityByTool.has(m.toolId)) {
        firstPriorityByTool.set(m.toolId, m.priority);
      }
    }
    return [...byPriority].sort((a, b) => {
      if (a.toolId === b.toolId) {
        const sortDiff =
          (b.quotaSortValue ?? b.quotaPercent) - (a.quotaSortValue ?? a.quotaPercent);
        if (sortDiff !== 0) return sortDiff;
        return b.quotaPercent - a.quotaPercent || a.priority - b.priority;
      }
      return (
        (firstPriorityByTool.get(a.toolId) ?? a.priority) -
        (firstPriorityByTool.get(b.toolId) ?? b.priority)
      );
    });
  }

  if (strategy === "round_robin") {
    const offset = todayRequests % byPriority.length;
    return [...byPriority.slice(offset), ...byPriority.slice(0, offset)];
  }

  return byPriority;
}

/**
 * 候选账号可用的模型 ID（已按工具前缀作用域化）。
 *
 * 历史实现给「按候选账号新建的成员」写死 `supportedModels: []`：
 * 该账号明明已被实时探测到可用模型，进入专属号池后却不贡献任何模型，
 * Agent 侧看到的就是一份**比实际更少**的模型目录。
 * 这里继承候选账号的真实模型列表（实时探测结果优先，回退到默认模型）。
 */
function candidateScopedModels(cand: UpstreamAccountCandidate): string[] {
  const discovered = (cand.modelOptions ?? [])
    .map((opt) => opt.id?.trim())
    .filter((id): id is string => Boolean(id));
  const raw = discovered.length > 0 ? discovered : (cand.defaultModels ?? []);
  return Array.from(
    new Set(
      raw
        .map((mid) => mid.trim())
        .filter(Boolean)
        .map((mid) => formatScopedModelId(cand.toolId, mid))
    )
  );
}

/**
 * 解析指定 Agent 当前应操作的调度方案 ID：
 * - 若 Agent 已绑定有效方案，直接复用该方案（绝不隐式派生 `pool-agent-*` 专属池）；
 * - 否则复用内置「默认方案」(`pool-default`) 或首个可用方案，若尚无任何方案则在本地初始化默认方案。
 * 同时补齐方案里缺失的上游候选账号（初始 `supportedModels: []`）。
 */
function resolveOrEnsureTargetPlanForAgent(
  prevPools: AccountPool[],
  prevBindings: AgentBinding[],
  allCandidates: UpstreamAccountCandidate[],
  agentId: TargetAgentId
): {
  planId: string;
  nextPools: AccountPool[];
  nextBindings: AgentBinding[];
} {
  const binding = prevBindings.find((b) => b.agentId === agentId);
  const boundId = binding?.mountedPoolIds?.[0];
  const existing =
    (boundId ? prevPools.find((p) => p.id === boundId) : undefined) ??
    prevPools.find((p) => p.id === DEFAULT_PLAN_ID) ??
    prevPools[0];

  if (existing) {
    const existingAccIds = new Set(existing.members.map((m) => m.accountId));
    const missingCandidates = allCandidates.filter((c) => !existingAccIds.has(c.accountId));
    let updatedPool = existing;
    if (missingCandidates.length > 0) {
      let nextPrio =
        existing.members.reduce((max, m) => Math.max(max, m.priority), 0) + 1;
      const appended: PoolMember[] = missingCandidates.map((cand) => ({
        id: `pm-${existing.id}-${cand.accountId}`,
        accountId: cand.accountId,
        toolId: cand.toolId,
        label: cand.label,
        uidMasked: cand.uidMasked,
        supportedModels: [],
        tier: cand.toolId === "custom_api_key" ? "t3_fallback" : "t1_primary",
        channel: cand.channel,
        enabled: true,
        priority: nextPrio++,
        quotaPercent: cand.quotaPercent,
        quotaText: cand.quotaText,
        quotaTextKey: cand.quotaTextKey,
        quotaTextParams: cand.quotaTextParams,
        isActiveOnClient: cand.isActiveOnClient,
        accountStatus: cand.accountStatus,
        codeArtsMode: cand.codeArtsMode,
        lastLatencyMs: 540,
      }));
      updatedPool = {
        ...existing,
        members: [...existing.members, ...appended],
      };
    }
    const nextPools = prevPools.map((p) => (p.id === existing.id ? updatedPool : p));
    const alreadyBound =
      binding?.mountedPoolIds.length === 1 && binding.mountedPoolIds[0] === existing.id;
    const nextBindings = alreadyBound
      ? prevBindings
      : prevBindings.map((b) =>
          b.agentId === agentId
            ? {
                ...b,
                mountedPoolIds: [existing.id],
              }
            : b
        );
    return { planId: existing.id, nextPools, nextBindings };
  }

  const builtMembers: PoolMember[] = allCandidates.map((cand, idx) => ({
    id: `pm-${DEFAULT_PLAN_ID}-${cand.accountId}`,
    accountId: cand.accountId,
    toolId: cand.toolId,
    label: cand.label,
    uidMasked: cand.uidMasked,
    supportedModels: [],
    tier: cand.toolId === "custom_api_key" ? "t3_fallback" : "t1_primary",
    channel: cand.channel,
    enabled: true,
    priority: idx + 1,
    quotaPercent: cand.quotaPercent,
    quotaText: cand.quotaText,
    quotaTextKey: cand.quotaTextKey,
    quotaTextParams: cand.quotaTextParams,
    isActiveOnClient: cand.isActiveOnClient,
    accountStatus: cand.accountStatus,
    codeArtsMode: cand.codeArtsMode,
    lastLatencyMs: 540,
  }));

  const defaultPlan: AccountPool = {
    id: DEFAULT_PLAN_ID,
    slug: "default",
    name: t("agents.plan.defaultName"),
    description: t("agents.plan.defaultDesc"),
    sceneTag: t("agents.plan.sceneTag"),
    enabled: true,
    strategy: "order",
    affinityMode: "auto_cache",
    skipActiveClientAccount: true,
    cooldownSeconds: 60,
    autoRefreshOn401: true,
    fallbackApiKeyEnabled: true,
    modelPolicies: syncPoolModelPolicies("default", builtMembers, []),
    members: builtMembers,
    todayRequests: 0,
    todayFailovers: 0,
    cacheHitRate: 0,
    createdAt: new Date().toISOString(),
  };

  const nextPools = [defaultPlan, ...prevPools];
  const nextBindings = prevBindings.map((b) =>
    b.agentId === agentId
      ? {
          ...b,
          mountedPoolIds: [DEFAULT_PLAN_ID],
          defaultModelKey: null,
        }
      : b
  );
  return { planId: DEFAULT_PLAN_ID, nextPools, nextBindings };
}

export function PoolPrototypeProvider({
  children,
  onToast,
}: {
  children: React.ReactNode;
  onToast?: (message: string, tone?: ToastTone) => void;
}) {
  const isTauriRuntime = detectTauriRuntime();
  // Mock 数据仅在「非 Tauri 运行时 + 开发构建」下启用；生产构建即使探测失效也只展示空态，
  // 绝不回落到假号池/假候选/假成功。
  const showMock = !isTauriRuntime && import.meta.env.DEV;
  const [gateway, setGateway] = useState<GatewayRuntimeState>(() =>
    isTauriRuntime
      ? { ...INITIAL_GATEWAY_STATE, running: false }
      : INITIAL_GATEWAY_STATE
  );
  const [pools, setPools] = useState<AccountPool[]>(() =>
    showMock ? INITIAL_POOLS : []
  );
  const [selectedPoolId, setSelectedPoolId] = useState<string>(() =>
    showMock ? INITIAL_POOLS[0].id : ""
  );
  const [candidates, setCandidates] = useState<UpstreamAccountCandidate[]>(() =>
    showMock ? AVAILABLE_UPSTREAM_CANDIDATES : []
  );
  const [rawBindings, setRawBindings] = useState<AgentBinding[]>(() =>
    showMock
      ? createInitialAgentBindings(INITIAL_POOLS, INITIAL_GATEWAY_STATE)
      : createInitialAgentBindings([], INITIAL_GATEWAY_STATE)
  );
  const [traces, setTraces] = useState<RoutingTraceItem[]>(() =>
    showMock ? INITIAL_ROUTING_TRACES : []
  );
  const [isWorkspaceReady, setIsWorkspaceReady] = useState<boolean>(showMock);
  const [nowMs, setNowMs] = useState<number>(() => Date.now());
  const [isRefreshingModels, setIsRefreshingModels] = useState<boolean>(false);
  const sessionAffinityRef = useRef<Record<string, string>>({});
  const gatewayRef = useRef<GatewayRuntimeState>(gateway);
  gatewayRef.current = gateway;
  const poolsRef = useRef<AccountPool[]>(pools);
  poolsRef.current = pools;
  const rawBindingsRef = useRef<AgentBinding[]>(rawBindings);
  rawBindingsRef.current = rawBindings;
  // 命令响应乱序保护：仅应用「不小于已应用序号」的快照，避免旧响应覆盖新状态。
  const opSeqRef = useRef(0);
  // 模型勾选的合并写入队列（key = agentId:toolId）
  const pendingModelWritesRef = useRef<Map<string, PendingModelWrite>>(new Map());
  const modelWriteGenRef = useRef<Map<string, number>>(new Map());
  const modelFlushPromiseRef = useRef<Promise<void>>(Promise.resolve());
  const modelWriteTimerRef = useRef<number | null>(null);
  // 抑制「本次命令自己触发的重复刷新」，只吞自己那一次事件（见 eventRefreshGuard）
  const selfEventGuardRef = useRef<SelfEventGuard>(EMPTY_GUARD);
  const gatewayBusyRef = useRef(false);
  const [gatewayBusy, setGatewayBusy] = useState(false);
  const [detectingAgents, setDetectingAgents] = useState(false);
  const [restartingAgentId, setRestartingAgentId] = useState<TargetAgentId | null>(null);
  const appliedSeqRef = useRef(0);
  const ensureInFlightRef = useRef<Map<string, Promise<void>>>(new Map());
  const refreshingModelsRef = useRef(false);

  const hasActiveCooldown = useMemo(
    () =>
      pools.some((p) =>
        p.members.some((m) => typeof m.cooldownUntilMs === "number" && m.cooldownUntilMs > nowMs)
      ),
    [pools, nowMs]
  );

  useEffect(() => {
    if (!hasActiveCooldown) return;
    let timer: number | null = null;
    const startTimer = () => {
      if (timer !== null) return;
      timer = window.setInterval(() => {
        setNowMs(Date.now());
      }, 1000);
    };
    const stopTimer = () => {
      if (timer !== null) {
        window.clearInterval(timer);
        timer = null;
      }
    };
    const syncVisibility = () => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden") {
        stopTimer();
      } else {
        setNowMs(Date.now());
        startTimer();
      }
    };
    syncVisibility();
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", syncVisibility);
    }
    return () => {
      stopTimer();
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", syncVisibility);
      }
    };
  }, [hasActiveCooldown]);

  const notify = useCallback(
    (msg: string, tone: ToastTone = "info") => {
      onToast?.(msg, tone);
    },
    [onToast]
  );

  const applyWorkspaceState = useCallback((ws: PoolWorkspaceState) => {
    setGateway(ws.gateway);
    // 未落库的模型勾选必须重放到新快照上：模型勾选有 250ms 防抖窗口，
    // 窗口内回流的后端快照会把乐观更新整份覆盖掉，导致「勾了两个只生效一个」。
    setPools(
      reapplyPendingModelWrites(ws.pools, ws.agentBindings, pendingModelWritesRef.current)
    );
    setCandidates(ws.candidates);
    setRawBindings(ws.agentBindings);
    setTraces(ws.traces);
    setIsWorkspaceReady(true);
    setSelectedPoolId((prev) =>
      ws.pools.some((p) => p.id === prev) ? prev : (ws.pools[0]?.id ?? "")
    );
  }, []);

  const refreshWorkspace = useCallback(async (): Promise<boolean> => {
    if (!isTauriRuntime) return false;
    const seq = ++opSeqRef.current;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const ws = await invoke<PoolWorkspaceState>("get_pool_workspace_state");
      if (seq < appliedSeqRef.current) return false;
      appliedSeqRef.current = seq;
      applyWorkspaceState(ws);
      return true;
    } catch (err) {
      // 读取失败也要放行「已就绪」：否则视图会永远停在骨架态。
      // 此时展示的是空集合 + 一条错误 toast，用户还能点刷新重试。
      setIsWorkspaceReady(true);
      notify(
        t("pool.toast.loadFailed", {
          err: localizeBackendError(err instanceof Error ? err.message : String(err)),
        }),
        "error"
      );
      return false;
    }
  }, [applyWorkspaceState, isTauriRuntime, notify]);

  const refreshUpstreamModels = useCallback(
    async (accountId?: string) => {
      if (refreshingModelsRef.current) return;
      refreshingModelsRef.current = true;
      setIsRefreshingModels(true);
      try {
        if (!isTauriRuntime) {
          notify(t("pool.toast.previewAligned"), "info");
          return;
        }
        const seq = ++opSeqRef.current;
        const { invoke } = await import("@tauri-apps/api/core");
        const result = await invoke<RefreshUpstreamModelsResult>(
          "refresh_upstream_models_cmd",
          { accountId: accountId ?? null }
        );
        if (seq >= appliedSeqRef.current) {
          appliedSeqRef.current = seq;
          selfEventGuardRef.current = markSelfEvent(selfEventGuardRef.current, Date.now());
          applyWorkspaceState(result.workspace);
        }
        notify(
          describeProbeResult(result, accountId),
          probeTone(result)
        );
      } catch (err) {
        notify(
          t("pool.toast.refreshModelsFailed", {
            err: localizeBackendError(err instanceof Error ? err.message : String(err)),
          }),
          "error"
        );
      } finally {
        refreshingModelsRef.current = false;
        setIsRefreshingModels(false);
      }
    },
    [applyWorkspaceState, isTauriRuntime, notify]
  );

  /**
   * TTL 感知的自动探测：只探测「缓存已过期或缺失」的账号。
   *
   * 触发点：账号导入/OAuth 完成后（`qwitch://account-updated` 事件）、
   * 首次进入 Agent 调度页。静默执行：失败只记日志，不打扰用户；
   * 探测结果通过 `qwitch://pool-workspace-updated` 事件回流刷新。
   */
  const ensureUpstreamModels = useCallback(
    async (accountId?: string) => {
      if (!isTauriRuntime) return;
      const key = accountId ?? "__all__";
      const existing = ensureInFlightRef.current.get(key);
      if (existing) {
        return existing;
      }
      const task = (async () => {
        try {
          const { invoke } = await import("@tauri-apps/api/core");
          await invoke<EnsureUpstreamModelsResult>(
            "ensure_upstream_models_cmd",
            { accountId: accountId ?? null }
          );
          // 探测完成且有更新时，后端会主动 emit `qwitch://pool-workspace-updated` 事件回流。
        } catch (err) {
          // 自动探测失败不应打断用户操作：保留静态兜底目录即可。
          console.warn(t("pool.dev.autoProbeFailed"), err);
        } finally {
          ensureInFlightRef.current.delete(key);
        }
      })();
      ensureInFlightRef.current.set(key, task);
      return task;
    },
    [isTauriRuntime]
  );

  const syncWorkspaceCommand = useCallback(
    async (command: string, args?: Record<string, unknown>): Promise<boolean> => {
      if (!isTauriRuntime) return true;
      const seq = ++opSeqRef.current;
      try {
        const { invoke } = await import("@tauri-apps/api/core");
        const ws = await invoke<PoolWorkspaceState>(command, args);
        if (seq >= appliedSeqRef.current) {
          appliedSeqRef.current = seq;
          // 命令已返回最新快照：随后由本次 emit 触发的事件刷新是纯重复劳动
          // （再构建一遍 200KB 全量快照）。登记一次「待跳过」，只吞掉自己那一次。
          selfEventGuardRef.current = markSelfEvent(selfEventGuardRef.current, Date.now());
          applyWorkspaceState(ws);
        }
        return true;
      } catch (err) {
        notify(
          t("pool.toast.syncFailed", {
            err: localizeBackendError(err instanceof Error ? err.message : String(err)),
          }),
          "error"
        );
        void refreshWorkspace();
        return false;
      }
    },
    [applyWorkspaceState, isTauriRuntime, notify, refreshWorkspace]
  );

  /**
   * 合并同一 (agent, tool) 的高频模型勾选。
   *
   * 单次写库 + 写 Agent 配置 + 回读快照约 200ms；连点 5 个模型会串成秒级。
   * 这里以 250ms 为窗口只下发最终列表一次，乐观更新已在前端即时生效。
   */
  const flushModelWrites = useCallback((): Promise<void> => {
    if (modelWriteTimerRef.current !== null) {
      window.clearTimeout(modelWriteTimerRef.current);
      modelWriteTimerRef.current = null;
    }
    if (pendingModelWritesRef.current.size === 0) {
      return modelFlushPromiseRef.current;
    }
    const entries = Array.from(pendingModelWritesRef.current.entries()).map(([key, write]) => ({
      key,
      write,
      gen: modelWriteGenRef.current.get(key) ?? 0,
    }));
    const nextRun = modelFlushPromiseRef.current.then(async () => {
      for (const { key, write, gen } of entries) {
        if ((modelWriteGenRef.current.get(key) ?? 0) !== gen) continue;
        if (pendingModelWritesRef.current.get(key) !== write) continue;
        // 仅在真正下发本条前移除自己，保留后续未落盘工具的乐观状态不被回写覆盖
        pendingModelWritesRef.current.delete(key);
        const ok =
          write.kind === "plan" && write.poolId
            ? await syncWorkspaceCommand("set_plan_tool_models_cmd", {
                poolId: write.poolId,
                toolId: write.toolId,
                modelIds: write.modelIds,
                enableListed: write.enableListed ?? true,
              })
            : await syncWorkspaceCommand("set_agent_tool_models_cmd", {
                agentId: write.agentId,
                toolId: write.toolId,
                modelIds: write.modelIds,
                defaultModelKey: write.defaultModelKey,
                enableListed: write.enableListed ?? false,
              });
        if ((modelWriteGenRef.current.get(key) ?? 0) !== gen) continue;
        if (ok && !write.silent) {
          notify(write.message, "success");
        }
      }
    });
    modelFlushPromiseRef.current = nextRun.catch(() => {});
    return nextRun;
  }, [notify, syncWorkspaceCommand]);

  const queueModelWrite = useCallback(
    (write: PendingModelWrite) => {
      const key =
        write.kind === "plan" && write.poolId
          ? `plan:${write.poolId}:${write.toolId}`
          : `${write.agentId}:${write.toolId}`;
      pendingModelWritesRef.current.set(key, write);
      if (modelWriteTimerRef.current !== null) {
        window.clearTimeout(modelWriteTimerRef.current);
      }
      modelWriteTimerRef.current = window.setTimeout(() => {
        modelWriteTimerRef.current = null;
        void flushModelWrites();
      }, MODEL_WRITE_DEBOUNCE_MS);
    },
    [flushModelWrites]
  );

  const cancelPendingModelWrites = useCallback((agentId?: TargetAgentId, toolId?: string) => {
    if (agentId) {
      const prefix = toolId ? `${agentId}:${toolId}` : `${agentId}:`;
      for (const key of Array.from(pendingModelWritesRef.current.keys())) {
        if (toolId ? key === prefix : key.startsWith(prefix)) {
          pendingModelWritesRef.current.delete(key);
          modelWriteGenRef.current.set(key, (modelWriteGenRef.current.get(key) ?? 0) + 1);
        }
      }
      if (toolId) {
        modelWriteGenRef.current.set(prefix, (modelWriteGenRef.current.get(prefix) ?? 0) + 1);
      } else {
        for (const key of Array.from(modelWriteGenRef.current.keys())) {
          if (key.startsWith(prefix)) {
            modelWriteGenRef.current.set(key, (modelWriteGenRef.current.get(key) ?? 0) + 1);
          }
        }
      }
      if (pendingModelWritesRef.current.size === 0 && modelWriteTimerRef.current !== null) {
        window.clearTimeout(modelWriteTimerRef.current);
        modelWriteTimerRef.current = null;
      }
      return;
    }
    for (const key of Array.from(pendingModelWritesRef.current.keys())) {
      modelWriteGenRef.current.set(key, (modelWriteGenRef.current.get(key) ?? 0) + 1);
    }
    for (const key of Array.from(modelWriteGenRef.current.keys())) {
      modelWriteGenRef.current.set(key, (modelWriteGenRef.current.get(key) ?? 0) + 1);
    }
    pendingModelWritesRef.current.clear();
    if (modelWriteTimerRef.current !== null) {
      window.clearTimeout(modelWriteTimerRef.current);
      modelWriteTimerRef.current = null;
    }
  }, []);

  // 卸载前把未下发的勾选写回，避免「点了但没保存」
  useEffect(() => () => {
    void flushModelWrites();
  }, [flushModelWrites]);

  useEffect(() => {
    if (!isTauriRuntime) return;
    let disposed = false;
    const unlisteners: Array<() => void> = [];
    let debounceTimer: number | null = null;

    const isTrayWindow =
      typeof window !== "undefined" &&
      new URLSearchParams(window.location.search).get("view") === "tray";
    let trayDirty = false;
    let pendingAllowsSelfSkip: boolean | null = null;
    const scheduleRefresh = (allowSelfEventSkip: boolean) => {
      pendingAllowsSelfSkip =
        pendingAllowsSelfSkip === null
          ? allowSelfEventSkip
          : pendingAllowsSelfSkip && allowSelfEventSkip;
      if (debounceTimer !== null) window.clearTimeout(debounceTimer);
      debounceTimer = window.setTimeout(() => {
        debounceTimer = null;
        const canSkip = pendingAllowsSelfSkip ?? false;
        pendingAllowsSelfSkip = null;
        if (disposed) return;
        // 只跳过「自己命令刚回填快照」对应的 pool-workspace-updated 事件；
        // account-updated 不应消费 selfEventGuardRef，避免误吞后续 pool-workspace-updated。
        if (canSkip) {
          // 一次性消费全部计数：80ms 防抖把 N 个事件合并成一次刷新，
          // 只扣 1 个会让剩下的残留到窗口期内，把后续真实变更的刷新也吞掉。
          const decision = consumeAllSelfEvents(selfEventGuardRef.current, Date.now());
          selfEventGuardRef.current = decision.next;
          if (decision.skip) return;
        }
        // 隐藏的托盘窗口不在后台触发全量 get_pool_workspace_state，改为仅打脏标记，显示时再刷新
        if (
          isTrayWindow &&
          typeof document !== "undefined" &&
          document.visibilityState === "hidden"
        ) {
          trayDirty = true;
          return;
        }
        // 只有快照真正应用成功才清脏标记：读取失败时保留标记，下次显示时自动重试，
        // 否则隐藏期间的状态变化会因为一次失败而永久丢失。
        void refreshWorkspace().then((applied) => {
          if (applied) trayDirty = false;
        });
      }, 80);
    };

    let trayFlushing = false;
    const flushTrayDirty = () => {
      if (
        !disposed &&
        !trayFlushing &&
        isTrayWindow &&
        trayDirty &&
        typeof document !== "undefined" &&
        document.visibilityState === "visible"
      ) {
        trayFlushing = true;
        void refreshWorkspace().then((applied) => {
          trayFlushing = false;
          if (applied) trayDirty = false;
        });
      }
    };
    if (isTrayWindow && typeof document !== "undefined") {
      document.addEventListener("visibilitychange", flushTrayDirty);
    }
    if (isTrayWindow && typeof window !== "undefined") {
      window.addEventListener("focus", flushTrayDirty);
    }

    void refreshWorkspace();
    // 启动时补一次 TTL 感知的探测：缓存缺失或已过期的账号在这里被拉齐，
    // 用户不必先点一次「刷新真实模型」才能看到完整目录（托盘窗口跳过以防重复探测）。
    if (!isTrayWindow) {
      void ensureUpstreamModels();
    }

    void (async () => {
      try {
        const { listen } = await import("@tauri-apps/api/event");
        const register = async <T = unknown>(
          eventName: string,
          allowSelfEventSkip: boolean,
          onEvent?: (payload: T) => void
        ) => {
          const fn = await listen<T>(eventName, (event) => {
            if (disposed) return;
            scheduleRefresh(allowSelfEventSkip);
            onEvent?.(event.payload);
          });
          if (disposed) fn();
          else unlisteners.push(fn);
        };
        await Promise.all([
          register("qwitch://pool-workspace-updated", true),
          // 账号导入 / OAuth 授权完成 → 立刻探测该账号的真实模型目录
          register<string>("qwitch://account-updated", false, (payload) => {
            if (isTrayWindow) return;
            const accountId =
              typeof payload === "string" && payload.trim() ? payload.trim() : undefined;
            void ensureUpstreamModels(accountId);
          }),
        ]);
      } catch {
        // Ignore event subscription errors in non-Tauri environments.
      }
    })();

    return () => {
      disposed = true;
      if (debounceTimer !== null) window.clearTimeout(debounceTimer);
      if (isTrayWindow && typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", flushTrayDirty);
      }
      if (isTrayWindow && typeof window !== "undefined") {
        window.removeEventListener("focus", flushTrayDirty);
      }
      for (const unlisten of unlisteners) unlisten();
    };
  }, [ensureUpstreamModels, isTauriRuntime, refreshWorkspace]);

  // 实时同步每个 Agent 的多号池配置 Diff 与代理预警（Tauri 模式优先保留 Rust 磁盘探测结果）
  const agentBindings = useMemo<AgentBinding[]>(() => {
    // 顺序由后端注册表快照决定（内置在前、外部入口按 ID 排序），前端不再维护静态顺序表。
    return rawBindings.map((binding) => {
      const validPoolIds = binding.mountedPoolIds.filter((pid) =>
        pools.some((p) => p.id === pid)
      );
      const validDefaultKey = resolveValidDefaultModelKey(
        binding.agentId,
        validPoolIds,
        binding.defaultModelKey,
        pools
      );
      if (isTauriRuntime && (binding.beforeSnippet || binding.afterSnippet)) {
        return {
          ...binding,
          mountedPoolIds: validPoolIds,
          defaultModelKey: validDefaultKey,
        };
      }
      const snippets = buildAgentConfigSnippets(
        binding.agentId,
        validPoolIds,
        validDefaultKey,
        pools,
        gateway,
        binding.options,
        binding.status === "drifted"
      );
      const proxyWarning =
        binding.agentId === "codex_desktop" && gateway.globalProxyDetected
          ? t("pool.hint.proxy502")
          : undefined;
      return {
        ...binding,
        mountedPoolIds: validPoolIds,
        defaultModelKey: validDefaultKey,
        proxyWarning,
        ...snippets,
      };
    });
  }, [rawBindings, pools, gateway, isTauriRuntime]);

  const toggleGateway = useCallback(async () => {
    if (gatewayBusyRef.current) return;
    gatewayBusyRef.current = true;
    setGatewayBusy(true);
    const wasRunning = gateway.running;
    try {
      if (!isTauriRuntime) {
        setGateway((prev) => ({ ...prev, running: !prev.running }));
        notify(
          wasRunning
            ? t("pool.toast.previewGatewayStopped")
            : t("pool.toast.previewGatewayRunning"),
          "info"
        );
        return;
      }
      const seq = ++opSeqRef.current;
      const { invoke } = await import("@tauri-apps/api/core");
      const ws = await invoke<PoolWorkspaceState>("toggle_gateway_server");
      if (seq >= appliedSeqRef.current) {
        appliedSeqRef.current = seq;
        selfEventGuardRef.current = markSelfEvent(selfEventGuardRef.current, Date.now());
        applyWorkspaceState(ws);
      }
      if (ws.gateway.running) {
        notify(
          t("pool.toast.gatewayStarted", {
            host: ws.gateway.host,
            port: ws.gateway.port,
          }),
          "success"
        );
      } else {
        notify(t("pool.toast.gatewayStopped"), "warning");
      }
    } catch (err) {
      // 启动失败（如端口被占用）必须如实反馈，并回读真实运行态
      const message = localizeBackendError(err instanceof Error ? err.message : String(err));
      notify(t("pool.toast.gatewayToggleFailed", { action: wasRunning ? t("pool.toast.previewGatewayActionStop") : t("pool.toast.previewGatewayActionStart"), err: message }), "error");
      void refreshWorkspace();
    } finally {
      gatewayBusyRef.current = false;
      setGatewayBusy(false);
    }
  }, [applyWorkspaceState, gateway.running, isTauriRuntime, notify, refreshWorkspace]);

  const updateGatewayPort = useCallback(
    async (port: number) => {
      if (!Number.isFinite(port) || port < 1024 || port > 65535) {
        const message = t("pool.toast.portRange");
        notify(message, "error");
        return { ok: false, message };
      }
      if (!isTauriRuntime) {
        notify(t("pool.toast.portDesktopOnly"), "error");
        return { ok: false, message: t("pool.toast.portDesktopOnlyShort") };
      }
      try {
        const seq = ++opSeqRef.current;
        const { invoke } = await import("@tauri-apps/api/core");
        const ws = await invoke<PoolWorkspaceState>("update_gateway_port_cmd", { port });
        if (seq >= appliedSeqRef.current) {
          appliedSeqRef.current = seq;
          selfEventGuardRef.current = markSelfEvent(selfEventGuardRef.current, Date.now());
          applyWorkspaceState(ws);
        }
        const runningDesktopAgentNames = ws.agentBindings
          .filter((b) => b.requiresRestartOnGatewayChange === true && b.running)
          .map((b) => b.name);
        notify(
          t("pool.toast.portUpdated", { port }),
          "success"
        );
        return { ok: true, runningDesktopAgentNames };
      } catch (err) {
        const message = localizeBackendError(err instanceof Error ? err.message : String(err));
        notify(t("pool.toast.portUpdateFailed", { err: message }), "error");
        return { ok: false, message };
      }
    },
    [applyWorkspaceState, isTauriRuntime, notify]
  );

  const checkGatewayPort = useCallback(
    async (port: number) => {
      if (!isTauriRuntime) {
        return { available: true, inUseBySelf: false, message: t("pool.toast.previewSkipCheck") };
      }
      try {
        const { invoke } = await import("@tauri-apps/api/core");
        const res = await invoke<{
          available: boolean;
          inUseBySelf: boolean;
          message: string;
        }>("check_gateway_port_available_cmd", { port });
        let localizedMessage = res.message;
        if (res.inUseBySelf) {
          localizedMessage = t("gatewayPort.selfInUse");
        } else if (res.available) {
          localizedMessage = t("gatewayPort.available");
        } else if (res.message.startsWith("ERR_PORT_IN_USE|")) {
          const usedPort = res.message.slice("ERR_PORT_IN_USE|".length) || String(port);
          localizedMessage = t("gatewayPort.portInUse", { port: usedPort });
        } else if (res.message.startsWith("ERR_PORT_CHECK_FAILED|")) {
          const detail = res.message.slice("ERR_PORT_CHECK_FAILED|".length);
          localizedMessage = t("gatewayPort.probeFailed", { err: detail });
        } else {
          localizedMessage = localizeBackendError(res.message);
        }
        return { ...res, message: localizedMessage };
      } catch (err) {
        return {
          available: false,
          inUseBySelf: false,
          message: localizeBackendError(err instanceof Error ? err.message : String(err)),
        };
      }
    },
    [isTauriRuntime]
  );

  const restartRunningDesktopAgents = useCallback(async () => {
    if (!isTauriRuntime) {
      return { restarted: [], failed: [], count: 0 };
    }
    // 需要重启的桌面端由后端 DTO 标记，前端不再维护 Agent ID 白名单。
    const restarted: string[] = [];
    const failed: string[] = [];
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      // 先刷新一次运行态，避免在设置页（无 6s 轮询）按陈旧 running 误判
      let bindings = rawBindingsRef.current;
      try {
        const seq = ++opSeqRef.current;
        const ws = await invoke<PoolWorkspaceState>("get_pool_workspace_state");
        if (seq >= appliedSeqRef.current) {
          appliedSeqRef.current = seq;
          applyWorkspaceState(ws);
        }
        bindings = ws.agentBindings;
      } catch {
        /* 刷新失败则沿用本地状态 */
      }
      const targets = bindings.filter(
        (b) => b.requiresRestartOnGatewayChange === true && b.running
      );
      if (targets.length === 0) {
        notify(t("pool.toast.noRunningAgents"), "info");
        return { restarted: [], failed: [], count: 0 };
      }
      for (const b of targets) {
        try {
          await invoke("restart_agent_client_cmd", { agentId: b.agentId });
          restarted.push(b.name);
        } catch (err) {
          failed.push(`${b.name}: ${localizeBackendError(err instanceof Error ? err.message : String(err))}`);
        }
      }
      if (failed.length > 0) {
        notify(
          t("pool.toast.restartSomeFailed", { restarted: restarted.length, failed: failed.length, names: failed.join(t("pool.probe.reasonSep")) }),
          "error"
        );
      } else {
        notify(t("pool.toast.restartedAgents", { count: restarted.length }), "success");
      }
      return { restarted, failed, count: targets.length };
    } catch (err) {
      notify(t("pool.toast.restartFailed", { err: localizeBackendError(err instanceof Error ? err.message : String(err)) }), "error");
      return { restarted, failed, count: 0 };
    }
  }, [applyWorkspaceState, isTauriRuntime, notify]);

  const cycleBridgeRuntime = useCallback(() => {
    const order: GatewayRuntimeState["bridgeRuntime"][] = [
      "bun_ready",
      "node_ready",
      "missing",
    ];
    const prev = gatewayRef.current;
    const next = order[(order.indexOf(prev.bridgeRuntime) + 1) % order.length];
    const version =
      next === "bun_ready"
        ? "Bun 1.2.15"
        : next === "node_ready"
          ? t("pool.label.runtimeFallback")
          : t("pool.label.runtimeMissing");
    setGateway((curr) => ({ ...curr, bridgeRuntime: next, bridgeVersion: version }));
    notify(t("pool.toast.bridgeSwitched", { version }), "info");
    void syncWorkspaceCommand("cycle_bridge_runtime_cmd");
  }, [notify, syncWorkspaceCommand]);

  const toggleProxySimulation = useCallback(() => {
    const next = !gatewayRef.current.globalProxyDetected;
    setGateway((curr) => ({ ...curr, globalProxyDetected: next }));
    notify(
      next
        ? t("pool.toast.proxyWarningEnabled")
        : t("pool.toast.proxyWarningDisabled"),
      next ? "warning" : "success"
    );
    void syncWorkspaceCommand("toggle_proxy_simulation_cmd");
  }, [notify, syncWorkspaceCommand]);

  const createPool = useCallback(
    (input: CreatePoolInput): AccountPool => {
      const id =
        input.id ??
        `pool-${safeRandomUuid()}`;
      const slug = slugifyPoolName(input.name);
      const members: PoolMember[] = input.members.map((item, idx) => ({
        id: `pm-${safeRandomUuid()}`,
        accountId: item.candidate.accountId,
        toolId: item.candidate.toolId,
        label: item.candidate.label,
        uidMasked: item.candidate.uidMasked,
        supportedModels:
          item.supportedModels.length > 0
            ? Array.from(new Set(item.supportedModels))
            : item.candidate.defaultModels,
        tier:
          item.candidate.toolId === "custom_api_key"
            ? "t3_fallback"
            : item.tier,
        channel: item.candidate.channel,
        enabled: true,
        priority: idx + 1,
        quotaPercent: item.candidate.quotaPercent,
        quotaText: item.candidate.quotaText,
        quotaTextKey: item.candidate.quotaTextKey,
        quotaTextParams: item.candidate.quotaTextParams,
        isActiveOnClient: item.candidate.isActiveOnClient,
        accountStatus: item.candidate.accountStatus,
        codeArtsMode: item.candidate.codeArtsMode,
        lastLatencyMs: 520 + idx * 65,
      }));

      const enabledSet = input.enabledModelIds
        ? new Set(input.enabledModelIds)
        : undefined;

      const newPool: AccountPool = {
        id,
        slug,
        name: input.name.trim() || t("pool.label.unnamedPool"),
        description: input.description.trim() || t("pool.label.customPoolDesc"),
        sceneTag: input.sceneTag || t("pool.label.custom"),
        enabled: true,
        strategy: input.strategy,
        affinityMode: input.affinityMode,
        skipActiveClientAccount: input.skipActiveClientAccount,
        cooldownSeconds: input.cooldownSeconds,
        autoRefreshOn401: input.autoRefreshOn401,
        fallbackApiKeyEnabled: input.fallbackApiKeyEnabled,
        modelPolicies: syncPoolModelPolicies(slug, members, [], enabledSet),
        members,
        todayRequests: 0,
        todayFailovers: 0,
        cacheHitRate: 0,
        createdAt: new Date().toISOString(),
      };

      setPools((prev) => [newPool, ...prev]);
      setSelectedPoolId(newPool.id);

      notify(
        t("pool.toast.poolCreated", { name: newPool.name, members: members.length, models: newPool.modelPolicies.filter((p) => p.enabled).length }),
        "success"
      );

      if (isTauriRuntime) {
        void (async () => {
          try {
            const { invoke } = await import("@tauri-apps/api/core");
            const created = await invoke<AccountPool>("create_account_pool", {
              input: {
                id,
                name: newPool.name,
                description: newPool.description,
                sceneTag: newPool.sceneTag,
                strategy: newPool.strategy,
                affinityMode: newPool.affinityMode,
                skipActiveClientAccount: newPool.skipActiveClientAccount,
                cooldownSeconds: newPool.cooldownSeconds,
                autoRefreshOn401: newPool.autoRefreshOn401,
                fallbackApiKeyEnabled: newPool.fallbackApiKeyEnabled,
                members: input.members.map((m) => ({
                  accountId: m.candidate.accountId,
                  supportedModels: m.supportedModels,
                  tier: m.tier,
                })),
                enabledModelIds: input.enabledModelIds ?? null,
              },
            });
            selfEventGuardRef.current = markSelfEvent(selfEventGuardRef.current, Date.now());
            setPools((prev) => prev.map((p) => (p.id === created.id ? created : p)));
            void refreshWorkspace();
          } catch (err) {
            notify(t("pool.toast.savePoolFailed", { err: localizeBackendError(err instanceof Error ? err.message : String(err)) }), "error");
            void refreshWorkspace();
          }
        })();
      }
      return newPool;
    },
    [isTauriRuntime, notify, refreshWorkspace]
  );

  const updatePool = useCallback(
    (poolId: string, patch: Partial<AccountPool>) => {
      setPools((prev) =>
        prev.map((p) => (p.id === poolId ? { ...p, ...patch } : p))
      );
      if (isTauriRuntime) {
        void syncWorkspaceCommand("update_account_pool", {
          poolId,
          patch: {
            ...(patch.name !== undefined ? { name: patch.name } : {}),
            ...(patch.description !== undefined ? { description: patch.description } : {}),
            ...(patch.strategy !== undefined ? { strategy: patch.strategy } : {}),
            ...(patch.affinityMode !== undefined ? { affinityMode: patch.affinityMode } : {}),
            ...(patch.skipActiveClientAccount !== undefined
              ? { skipActiveClientAccount: patch.skipActiveClientAccount }
              : {}),
            ...(patch.cooldownSeconds !== undefined
              ? { cooldownSeconds: patch.cooldownSeconds }
              : {}),
            ...(patch.autoRefreshOn401 !== undefined
              ? { autoRefreshOn401: patch.autoRefreshOn401 }
              : {}),
            ...(patch.fallbackApiKeyEnabled !== undefined
              ? { fallbackApiKeyEnabled: patch.fallbackApiKeyEnabled }
              : {}),
            ...(patch.enabled !== undefined ? { enabled: patch.enabled } : {}),
          },
        });
      }
    },
    [isTauriRuntime, syncWorkspaceCommand]
  );

  const deletePool = useCallback(
    (poolId: string) => {
      if (poolId === DEFAULT_PLAN_ID || pools.length <= 1) {
        notify(t("agents.plan.cannotDeleteDefault"), "warning");
        return;
      }
      const planPrefix = `plan:${poolId}:`;
      for (const key of Array.from(pendingModelWritesRef.current.keys())) {
        if (key.startsWith(planPrefix)) {
          pendingModelWritesRef.current.delete(key);
          modelWriteGenRef.current.set(key, (modelWriteGenRef.current.get(key) ?? 0) + 1);
        }
      }
      const target = pools.find((p) => p.id === poolId);
      const remainingPools = pools.filter((p) => p.id !== poolId);
      setPools(remainingPools);
      if (selectedPoolId === poolId) {
        setSelectedPoolId(remainingPools[0]?.id ?? "");
      }
      setRawBindings((prev) =>
        prev.map((b) => {
          if (!b.mountedPoolIds.includes(poolId)) return b;
          const nextMounted = b.mountedPoolIds.filter((id) => id !== poolId);
          const nextDefault = resolveValidDefaultModelKey(
            b.agentId,
            nextMounted,
            b.defaultModelKey,
            remainingPools
          );
          return {
            ...b,
            mountedPoolIds: nextMounted,
            defaultModelKey: nextDefault,
            status: nextMounted.length === 0 ? "unbound" : b.status,
            driftReason: nextMounted.length === 0 ? undefined : b.driftReason,
            restartHint: nextMounted.length === 0 ? undefined : b.restartHint,
          };
        })
      );
      if (target) {
        notify(t("pool.toast.poolDeleted", { name: target.name }), "warning");
      }
      void syncWorkspaceCommand("delete_account_pool", { poolId });
    },
    [notify, pools, selectedPoolId, syncWorkspaceCommand]
  );

  const togglePoolEnabled = useCallback(
    (poolId: string) => {
      const target = poolsRef.current.find((p) => p.id === poolId);
      setPools((prev) =>
        prev.map((p) => (p.id !== poolId ? p : { ...p, enabled: !p.enabled }))
      );
      if (target) {
        const next = !target.enabled;
        notify(
          next ? t("pool.toast.poolEnabled", { name: target.name }) : t("pool.toast.poolPaused", { name: target.name }),
          next ? "success" : "warning"
        );
      }
      void syncWorkspaceCommand("toggle_account_pool_enabled", { poolId });
    },
    [notify, syncWorkspaceCommand]
  );

  const reorderPoolMember = useCallback(
    (poolId: string, memberId: string, direction: "up" | "down") => {
      setPools((prev) =>
        prev.map((p) => {
          if (p.id !== poolId) return p;
          const sorted = [...p.members].sort((a, b) => a.priority - b.priority);
          const idx = sorted.findIndex((m) => m.id === memberId);
          if (idx === -1) return p;
          const targetIdx = direction === "up" ? idx - 1 : idx + 1;
          if (targetIdx < 0 || targetIdx >= sorted.length) return p;
          const tmp = sorted[idx];
          sorted[idx] = sorted[targetIdx];
          sorted[targetIdx] = tmp;
          const normalized = sorted.map((m, i) => ({ ...m, priority: i + 1 }));
          return { ...p, members: normalized };
        })
      );
      void syncWorkspaceCommand("reorder_account_pool_member", {
        poolId,
        memberId,
        direction,
      });
    },
    [syncWorkspaceCommand]
  );

  const togglePoolMember = useCallback(
    (poolId: string, memberId: string) => {
      setPools((prev) =>
        prev.map((p) => {
          if (p.id !== poolId) return p;
          return {
            ...p,
            members: p.members.map((m) =>
              m.id === memberId ? { ...m, enabled: !m.enabled } : m
            ),
          };
        })
      );
      void syncWorkspaceCommand("toggle_account_pool_member", { poolId, memberId });
    },
    [syncWorkspaceCommand]
  );

  const togglePoolMemberModel = useCallback(
    (poolId: string, memberId: string, modelId: string) => {
      const targetMember = pools
        .find((p) => p.id === poolId)
        ?.members.find((m) => m.id === memberId);
      if (
        targetMember &&
        targetMember.supportedModels.includes(modelId) &&
        targetMember.supportedModels.length <= 1
      ) {
        notify(t("pool.toast.keepOneModel"), "warning");
        return;
      }
      setPools((prev) =>
        prev.map((p) => {
          if (p.id !== poolId) return p;
          const nextMembers = p.members.map((m) => {
            if (m.id !== memberId) return m;
            const exists = m.supportedModels.includes(modelId);
            if (exists && m.supportedModels.length <= 1) {
              return m;
            }
            const nextModels = exists
              ? m.supportedModels.filter((id) => id !== modelId)
              : [...m.supportedModels, modelId];
            return { ...m, supportedModels: nextModels };
          });
          return {
            ...p,
            members: nextMembers,
            modelPolicies: syncPoolModelPolicies(p.slug, nextMembers, p.modelPolicies),
          };
        })
      );
      void syncWorkspaceCommand("toggle_account_pool_member_model", {
        poolId,
        memberId,
        modelId,
      });
    },
    [notify, pools, syncWorkspaceCommand]
  );

  const updatePoolMemberTier = useCallback(
    (poolId: string, memberId: string, tier: MemberTier) => {
      const targetMember = pools
        .find((p) => p.id === poolId)
        ?.members.find((m) => m.id === memberId);
      if (targetMember?.toolId === "custom_api_key" && tier !== "t3_fallback") {
        notify(t("pool.toast.apiKeyTierLocked"), "warning");
        return;
      }
      setPools((prev) =>
        prev.map((p) => {
          if (p.id !== poolId) return p;
          return {
            ...p,
            members: p.members.map((m) => {
              if (m.id !== memberId) return m;
              if (m.toolId === "custom_api_key" && tier !== "t3_fallback") {
                return m;
              }
              return { ...m, tier };
            }),
          };
        })
      );
      const tierLabel = MEMBER_TIER_META[tier]?.label ?? tier;
      notify(t("pool.toast.tierAdjusted", { tier: tierLabel }), "success");
      void syncWorkspaceCommand("update_account_pool_member_tier", {
        poolId,
        memberId,
        tier,
      });
    },
    [notify, pools, syncWorkspaceCommand]
  );

  const togglePoolModelEnabled = useCallback(
    (poolId: string, modelId: string) => {
      setPools((prev) =>
        prev.map((p) => {
          if (p.id !== poolId) return p;
          return {
            ...p,
            modelPolicies: p.modelPolicies.map((mp) =>
              mp.modelId === modelId ? { ...mp, enabled: !mp.enabled } : mp
            ),
          };
        })
      );
      void syncWorkspaceCommand("toggle_account_pool_model_enabled", {
        poolId,
        modelId,
      });
    },
    [syncWorkspaceCommand]
  );

  const setPoolModelFallback = useCallback(
    (poolId: string, modelId: string, fallbackModelId: string | null) => {
      setPools((prev) =>
        prev.map((p) => {
          if (p.id !== poolId) return p;
          return {
            ...p,
            modelPolicies: p.modelPolicies.map((mp) =>
              mp.modelId === modelId ? { ...mp, fallbackModelId } : mp
            ),
          };
        })
      );
      notify(
        fallbackModelId
          ? t("pool.toast.fallbackSet", { model: modelId, fallback: fallbackModelId })
          : t("pool.toast.strictLockRestored", { model: modelId }),
        "info"
      );
      void syncWorkspaceCommand("set_account_pool_model_fallback", {
        poolId,
        modelId,
        fallbackModelId,
      });
    },
    [notify, syncWorkspaceCommand]
  );

  const setPoolModelThinking = useCallback(
    (
      poolId: string,
      modelId: string,
      defaultThinking: PoolModelPolicy["defaultThinking"]
    ) => {
      setPools((prev) =>
        prev.map((p) => {
          if (p.id !== poolId) return p;
          return {
            ...p,
            modelPolicies: p.modelPolicies.map((mp) =>
              mp.modelId === modelId ? { ...mp, defaultThinking } : mp
            ),
          };
        })
      );
      void syncWorkspaceCommand("set_account_pool_model_thinking", {
        poolId,
        modelId,
        defaultThinking,
      });
    },
    [syncWorkspaceCommand]
  );

  const addMembersToPool = useCallback(
    (poolId: string, newMembers: CreatePoolMemberInput[]) => {
      const valid = newMembers;

      setPools((prev) =>
        prev.map((p) => {
          if (p.id !== poolId) return p;
          const byAccId = new Map<string, CreatePoolMemberInput>(
            valid.map((v) => [v.candidate.accountId, v])
          );
          let nextMembers = p.members.map((existing) => {
            const incoming = byAccId.get(existing.accountId);
            if (!incoming) return existing;
            byAccId.delete(existing.accountId);
            const mergedModels = Array.from(
              new Set([...existing.supportedModels, ...incoming.supportedModels])
            );
            return {
              ...existing,
              supportedModels: mergedModels,
            };
          });

          const startPriority = nextMembers.length + 1;
          const appended: PoolMember[] = Array.from(byAccId.values()).map((item, idx) => ({
            id: `pm-${safeRandomUuid()}`,
            accountId: item.candidate.accountId,
            toolId: item.candidate.toolId,
            label: item.candidate.label,
            uidMasked: item.candidate.uidMasked,
            supportedModels:
              item.supportedModels.length > 0
                ? Array.from(new Set(item.supportedModels))
                : item.candidate.defaultModels,
            tier:
              item.candidate.toolId === "custom_api_key"
                ? "t3_fallback"
                : item.tier,
            channel: item.candidate.channel,
            enabled: true,
            priority: startPriority + idx,
            quotaPercent: item.candidate.quotaPercent,
            quotaText: item.candidate.quotaText,
        quotaTextKey: item.candidate.quotaTextKey,
        quotaTextParams: item.candidate.quotaTextParams,
            isActiveOnClient: item.candidate.isActiveOnClient,
            accountStatus: item.candidate.accountStatus,
            codeArtsMode: item.candidate.codeArtsMode,
            lastLatencyMs: 560 + idx * 40,
          }));
          nextMembers = [...nextMembers, ...appended];
          return {
            ...p,
            members: nextMembers,
            modelPolicies: syncPoolModelPolicies(p.slug, nextMembers, p.modelPolicies),
          };
        })
      );
      notify(t("pool.toast.modelSlotsUpdated", { count: valid.length }), "success");
      void syncWorkspaceCommand("add_account_pool_members", {
        poolId,
        members: valid.map((m) => ({
          accountId: m.candidate.accountId,
          supportedModels: m.supportedModels,
          tier: m.tier,
        })),
      });
    },
    [notify, syncWorkspaceCommand]
  );

  const removePoolMember = useCallback(
    (poolId: string, memberId: string) => {
      setPools((prev) =>
        prev.map((p) => {
          if (p.id !== poolId) return p;
          const filtered = p.members
            .filter((m) => m.id !== memberId)
            .sort((a, b) => a.priority - b.priority)
            .map((m, i) => ({ ...m, priority: i + 1 }));
          return {
            ...p,
            members: filtered,
            modelPolicies: syncPoolModelPolicies(p.slug, filtered, p.modelPolicies),
          };
        })
      );
      notify(t("pool.toast.memberRemoved"), "info");
      void syncWorkspaceCommand("remove_account_pool_member", { poolId, memberId });
    },
    [notify, syncWorkspaceCommand]
  );

  const injectMemberCooldown = useCallback(
    (poolId: string, memberId: string) => {
      const now = Date.now();
      setNowMs(now);
      setPools((prev) =>
        prev.map((p) => {
          if (p.id !== poolId) return p;
          return {
            ...p,
            members: p.members.map((m) =>
              m.id === memberId
                ? { ...m, cooldownUntilMs: now + p.cooldownSeconds * 1000 }
                : m
            ),
          };
        })
      );
      notify(t("pool.toast.memberCooling"), "warning");
      void syncWorkspaceCommand("inject_pool_member_cooldown", { poolId, memberId });
    },
    [notify, syncWorkspaceCommand]
  );

  const clearMemberCooldown = useCallback(
    (poolId: string, memberId: string) => {
      setPools((prev) =>
        prev.map((p) => {
          if (p.id !== poolId) return p;
          return {
            ...p,
            members: p.members.map((m) =>
              m.id === memberId ? { ...m, cooldownUntilMs: undefined } : m
            ),
          };
        })
      );
      notify(t("pool.toast.memberCooldownCleared"), "success");
      void syncWorkspaceCommand("clear_pool_member_cooldown", { poolId, memberId });
    },
    [notify, syncWorkspaceCommand]
  );

  const authorizeCodeArtsIsolated = useCallback(
    (accountId: string) => {
      setCandidates((prev) =>
        prev.map((c) => {
          if (c.accountId !== accountId) return c;
          return {
            ...c,
            codeArtsMode: "isolated_oauth",
            label: c.label.replace(t("pool.label.clientImported"), t("pool.label.oauthIssued")),
            isActiveOnClient: false,
          };
        })
      );
      notify(
        t("pool.toast.codeartsOauthDone"),
        "success"
      );
      void syncWorkspaceCommand("authorize_codearts_isolated_cmd", { accountId });
    },
    [notify, syncWorkspaceCommand]
  );

  const applyAccountPresetModels = useCallback(
    (accountId: string) => {
      if (!isTauriRuntime) {
        notify(t("pool.toast.previewNoPreset"), "info");
        return;
      }
      void (async () => {
        const seq = ++opSeqRef.current;
        try {
          const { invoke } = await import("@tauri-apps/api/core");
          const ws = await invoke<PoolWorkspaceState>("apply_account_preset_models_cmd", {
            accountId,
          });
          if (seq >= appliedSeqRef.current) {
            appliedSeqRef.current = seq;
            selfEventGuardRef.current = markSelfEvent(selfEventGuardRef.current, Date.now());
            applyWorkspaceState(ws);
          }
          const count =
            ws.candidates.find((c) => c.accountId === accountId)?.modelOptions?.length ?? 0;
          notify(t("pool.toast.presetApplied", { count }), "success");
        } catch (err) {
          notify(
            t("pool.toast.presetFailed", { err: localizeBackendError(err instanceof Error ? err.message : String(err)) }),
            "error"
          );
        }
      })();
    },
    [applyWorkspaceState, isTauriRuntime, notify]
  );

  const applyMountedPoolsLocally = useCallback(
    (
      agentId: TargetAgentId,
      mountedPoolIds: string[],
      nextDefaultModelKey?: string | null
    ) => {
      const uniqueIds = Array.from(new Set(mountedPoolIds)).filter((id) =>
        pools.some((p) => p.id === id)
      );
      setRawBindings((prev) =>
        prev.map((b) => {
          if (b.agentId !== agentId) return b;
          if (uniqueIds.length === 0) {
            return {
              ...b,
              mountedPoolIds: [],
              defaultModelKey: null,
              status: "unbound",
              driftReason: undefined,
              restartHint: undefined,
            };
          }
          const needsRestart =
            b.running && b.requiresRestartOnGatewayChange === true;
          const nextDefault = resolveValidDefaultModelKey(
            agentId,
            uniqueIds,
            nextDefaultModelKey ?? b.defaultModelKey,
            pools
          );
          return {
            ...b,
            mountedPoolIds: uniqueIds,
            defaultModelKey: nextDefault,
            status: needsRestart ? "needs_restart" : "bound",
            driftReason: undefined,
            restartHint: !needsRestart
              ? undefined
              : agentId === "claude_desktop"
                ? t("pool.hint.claudeRestartModels3p")
                : agentId === "codex_desktop"
                  ? t("pool.hint.codexRestartAppServer")
                  : undefined,
            options: {
              ...b.options,
              dshDualCredsWritten:
                agentId === "dsh" ? true : b.options.dshDualCredsWritten,
            },
          };
        })
      );
      const agentName = rawBindings.find((b) => b.agentId === agentId)?.name ?? agentId;
      notify(
        uniqueIds.length === 0
          ? t("pool.toast.agentMountRestored", { name: agentName })
          : t("pool.toast.agentMountUpdated", { name: agentName, count: uniqueIds.length }),
        uniqueIds.length === 0 ? "info" : "success"
      );
      return uniqueIds;
    },
    [notify, pools, rawBindings]
  );

  const updateAgentMountedPools = useCallback(
    (
      agentId: TargetAgentId,
      mountedPoolIds: string[],
      nextDefaultModelKey?: string | null
    ) => {
      const uniqueIds = applyMountedPoolsLocally(
        agentId,
        mountedPoolIds,
        nextDefaultModelKey
      );
      void syncWorkspaceCommand("update_agent_mounted_pools_cmd", {
        agentId,
        mountedPoolIds: uniqueIds,
        defaultModelKey: nextDefaultModelKey ?? null,
      });
    },
    [applyMountedPoolsLocally, syncWorkspaceCommand]
  );

  const setAgentDefaultModel = useCallback(
    (agentId: TargetAgentId, modelKey: string) => {
      setRawBindings((prev) =>
        prev.map((b) => {
          if (b.agentId !== agentId) return b;
          const [poolId] = modelKey.split("::");
          const nextMounted = b.mountedPoolIds.includes(poolId)
            ? b.mountedPoolIds
            : [...b.mountedPoolIds, poolId];
          const needsRestart = agentId === "codex_desktop" && b.running;
          return {
            ...b,
            mountedPoolIds: nextMounted,
            defaultModelKey: modelKey,
            status: needsRestart ? "needs_restart" : b.status === "unbound" ? "bound" : b.status,
            restartHint: needsRestart
              ? t("pool.hint.defaultModelRestart")
              : b.status === "needs_restart"
                ? b.restartHint
                : undefined,
          };
        })
      );
      const modelName = modelKey.split("::")[1] ?? modelKey;
      notify(t("pool.toast.defaultModelSwitched", { model: modelName }), "success");
      void syncWorkspaceCommand("set_agent_default_model_cmd", { agentId, modelKey });
    },
    [notify, syncWorkspaceCommand]
  );

  const mountPoolToAgents = useCallback(
    (poolId: string, agentIds: TargetAgentId[]) => {
      const targetPool = pools.find((p) => p.id === poolId);
      if (!targetPool || agentIds.length === 0) return;
      const set = new Set(agentIds);
      setRawBindings((prev) =>
        prev.map((b) => {
          if (!set.has(b.agentId)) return b;
          const nextMounted = b.mountedPoolIds.includes(poolId)
            ? b.mountedPoolIds
            : [...b.mountedPoolIds, poolId];
          const needsRestart =
            b.running && b.requiresRestartOnGatewayChange === true;
          const nextDefault = resolveValidDefaultModelKey(
            b.agentId,
            nextMounted,
            b.defaultModelKey ?? makeDefaultModelKey(poolId, targetPool.modelPolicies.find((m) => m.enabled)?.modelId ?? ""),
            pools
          );
          return {
            ...b,
            mountedPoolIds: nextMounted,
            defaultModelKey: nextDefault,
            status: needsRestart ? "needs_restart" : "bound",
            driftReason: undefined,
            restartHint: !needsRestart
              ? undefined
              : b.agentId === "claude_desktop"
                ? t("pool.hint.claudeRestartPools")
                : b.agentId === "codex_desktop"
                  ? t("pool.hint.codexCatalogRestart")
                  : undefined,
            options: {
              ...b.options,
              dshDualCredsWritten:
                b.agentId === "dsh" ? true : b.options.dshDualCredsWritten,
            },
          };
        })
      );
      notify(t("pool.toast.poolAppendedToAgents", { pool: targetPool.name, count: agentIds.length }), "success");
      void syncWorkspaceCommand("mount_pool_to_agents_cmd", { poolId, agentIds });
    },
    [notify, pools, syncWorkspaceCommand]
  );

  const unmountPoolFromAgent = useCallback(
    (agentId: TargetAgentId, poolId: string) => {
      const targetBinding = rawBindings.find((b) => b.agentId === agentId);
      if (!targetBinding) return;
      const nextMounted = targetBinding.mountedPoolIds.filter((id) => id !== poolId);
      applyMountedPoolsLocally(agentId, nextMounted);
      void syncWorkspaceCommand("unmount_pool_from_agent_cmd", { agentId, poolId });
    },
    [applyMountedPoolsLocally, rawBindings, syncWorkspaceCommand]
  );

  const unbindAgent = useCallback(
    (agentId: TargetAgentId) => {
      cancelPendingModelWrites(agentId);
      // 解绑 Agent 绝不清空所引用的方案，确保共享方案与其他 Agent 不受影响。
      setRawBindings((prev) =>
        prev.map((b) => {
          if (b.agentId !== agentId) return b;
          return {
            ...b,
            mountedPoolIds: [],
            defaultModelKey: null,
            status: "unbound",
            driftReason: undefined,
            restartHint: undefined,
          };
        })
      );
      const agentName = rawBindings.find((b) => b.agentId === agentId)?.name ?? agentId;
      notify(
        agentId === "codex_desktop"
          ? t("pool.toast.restoredTopLevel", { name: agentName })
          : t("pool.toast.restoredOriginal", { name: agentName }),
        "info"
      );
      void syncWorkspaceCommand("unbind_agent_cmd", { agentId });
    },
    [cancelPendingModelWrites, notify, rawBindings, syncWorkspaceCommand]
  );

  const bindAgentToPlan = useCallback(
    (
      agentId: TargetAgentId,
      poolId: string | null,
      defaultModelKey?: string | null
    ) => {
      cancelPendingModelWrites(agentId);
      const targetId = poolId?.trim() || null;
      if (!targetId) {
        unbindAgent(agentId);
        return;
      }
      const targetPool = poolsRef.current.find((p) => p.id === targetId);
      if (!targetPool) return;

      const agentName = rawBindingsRef.current.find((b) => b.agentId === agentId)?.name ?? agentId;
      const prefix = `${targetId}::`;
      const exposed = computeAgentExposedModels(
        {
          agentId,
          mountedPoolIds: [targetId],
          defaultModelKey: defaultModelKey ?? null,
        },
        poolsRef.current
      );
      const nextBindings = rawBindingsRef.current.map((b) => {
        if (b.agentId !== agentId) return b;
        const keptDefault =
          defaultModelKey ??
          (b.defaultModelKey?.startsWith(prefix) ? b.defaultModelKey : null);
        const validDefault =
          exposed.length === 0
            ? null
            : resolveValidDefaultModelKey(
                agentId,
                [targetId],
                keptDefault,
                poolsRef.current
              );
        const needsRestart =
          exposed.length > 0 && b.running && b.requiresRestartOnGatewayChange === true;
        return {
          ...b,
          mountedPoolIds: [targetId],
          defaultModelKey: validDefault,
          status: (exposed.length === 0
            ? "unbound"
            : needsRestart
              ? "needs_restart"
              : "bound") as AgentBinding["status"],
          driftReason: undefined,
          restartHint: !needsRestart
            ? undefined
            : agentId === "claude_desktop"
              ? t("pool.hint.claudeRestartModels3p")
              : agentId === "codex_desktop"
                ? t("pool.hint.codexRestartAppServer")
                : undefined,
        };
      });
      rawBindingsRef.current = nextBindings;
      setRawBindings(nextBindings);
      notify(
        exposed.length === 0
          ? t("agents.plan.toastBoundBlank", { agent: agentName, plan: targetPool.name })
          : t("agents.plan.toastBound", { agent: agentName, plan: targetPool.name }),
        "success"
      );
      void syncWorkspaceCommand("bind_agent_to_plan_cmd", {
        agentId,
        poolId: targetId,
        defaultModelKey: defaultModelKey ?? null,
      });
    },
    [cancelPendingModelWrites, notify, syncWorkspaceCommand, unbindAgent]
  );

  const createRoutingPlan = useCallback(
    async (
      name: string,
      opts?: {
        description?: string;
        sourcePoolId?: string | null;
        bindToAgentId?: TargetAgentId | null;
      }
    ): Promise<AccountPool | null> => {
      const trimmed = name.trim();
      if (!trimmed) {
        notify(t("agents.plan.toastNameRequired"), "warning");
        return null;
      }
      const description = opts?.description?.trim() ?? "";
      const sourcePoolId = opts?.sourcePoolId ?? null;

      if (isTauriRuntime) {
        const seq = ++opSeqRef.current;
        try {
          const { invoke } = await import("@tauri-apps/api/core");
          const res = await invoke<{
            pool: AccountPool;
            workspace: PoolWorkspaceState;
          }>("create_routing_plan_cmd", {
            name: trimmed,
            description,
            sourcePoolId,
          });
          if (seq >= appliedSeqRef.current) {
            appliedSeqRef.current = seq;
            selfEventGuardRef.current = markSelfEvent(selfEventGuardRef.current, Date.now());
            poolsRef.current = res.workspace.pools;
            rawBindingsRef.current = res.workspace.agentBindings;
            applyWorkspaceState(res.workspace);
          }
          notify(t("agents.plan.toastCreated", { name: res.pool.name }), "success");
          if (opts?.bindToAgentId) {
            bindAgentToPlan(opts.bindToAgentId, res.pool.id);
          }
          return res.pool;
        } catch (err) {
          notify(
            t("pool.toast.savePoolFailed", {
              err: localizeBackendError(err instanceof Error ? err.message : String(err)),
            }),
            "error"
          );
          return null;
        }
      }

      const src = sourcePoolId
        ? poolsRef.current.find((p) => p.id === sourcePoolId)
        : undefined;
      const id = `pool-${safeRandomUuid()}`;
      const slug = slugifyPoolName(trimmed);
      const members: PoolMember[] = src
        ? src.members.map((m, idx) => ({
            ...m,
            id: `pm-${id}-${m.accountId}`,
            priority: idx + 1,
          }))
        : candidates.map((cand, idx) => ({
            id: `pm-${id}-${cand.accountId}`,
            accountId: cand.accountId,
            toolId: cand.toolId,
            label: cand.label,
            uidMasked: cand.uidMasked,
            supportedModels: [],
            tier: cand.toolId === "custom_api_key" ? "t3_fallback" : "t1_primary",
            channel: cand.channel,
            enabled: true,
            priority: idx + 1,
            quotaPercent: cand.quotaPercent,
            quotaText: cand.quotaText,
            quotaTextKey: cand.quotaTextKey,
            quotaTextParams: cand.quotaTextParams,
            isActiveOnClient: cand.isActiveOnClient,
            accountStatus: cand.accountStatus,
            codeArtsMode: cand.codeArtsMode,
            lastLatencyMs: 540,
          }));
      const created: AccountPool = {
        id,
        slug,
        name: trimmed,
        description: description || src?.description || t("agents.plan.customDesc"),
        sceneTag: src?.sceneTag || t("agents.plan.sceneTag"),
        enabled: true,
        strategy: src?.strategy ?? "order",
        affinityMode: src?.affinityMode ?? "auto_cache",
        skipActiveClientAccount: src?.skipActiveClientAccount ?? true,
        cooldownSeconds: src?.cooldownSeconds ?? 60,
        autoRefreshOn401: src?.autoRefreshOn401 ?? true,
        fallbackApiKeyEnabled: src?.fallbackApiKeyEnabled ?? true,
        modelPolicies: src
          ? syncPoolModelPolicies(slug, members, src.modelPolicies)
          : [],
        members,
        todayRequests: 0,
        todayFailovers: 0,
        cacheHitRate: 0,
        createdAt: new Date().toISOString(),
      };
      const nextPools = [...poolsRef.current, created];
      poolsRef.current = nextPools;
      setPools(nextPools);
      notify(t("agents.plan.toastCreated", { name: created.name }), "success");
      if (opts?.bindToAgentId) {
        bindAgentToPlan(opts.bindToAgentId, created.id);
      }
      return created;
    },
    [applyWorkspaceState, bindAgentToPlan, candidates, isTauriRuntime, notify]
  );

  const renameRoutingPlan = useCallback(
    (poolId: string, name: string, description?: string) => {
      const trimmed = name.trim();
      if (!trimmed) {
        notify(t("agents.plan.toastNameRequired"), "warning");
        return;
      }
      updatePool(poolId, {
        name: trimmed,
        ...(description !== undefined ? { description: description.trim() } : {}),
      });
      notify(t("agents.plan.toastRenamed", { name: trimmed }), "success");
    },
    [notify, updatePool]
  );

  const getPlanBoundAgents = useCallback(
    (poolId: string): AgentBinding[] =>
      agentBindings.filter((b) => b.mountedPoolIds.includes(poolId)),
    [agentBindings]
  );

  const clearAgentWiring = useCallback(
    (agentId: TargetAgentId, mode: "restore" | "force") => {
      if (!isTauriRuntime) return;
      cancelPendingModelWrites(agentId);
      void (async () => {
        const seq = ++opSeqRef.current;
        try {
          const { invoke } = await import("@tauri-apps/api/core");
          const ws = await invoke<PoolWorkspaceState>("clear_agent_wiring_cmd", {
            agentId,
            mode,
          });
          if (seq >= appliedSeqRef.current) {
            appliedSeqRef.current = seq;
            selfEventGuardRef.current = markSelfEvent(selfEventGuardRef.current, Date.now());
            applyWorkspaceState(ws);
          }
          notify(
            mode === "force" ? t("pool.toast.forceCleared") : t("pool.toast.configRestored"),
            "success"
          );
        } catch (err) {
          notify(t("pool.toast.clearFailed", { err: localizeBackendError(err instanceof Error ? err.message : String(err)) }), "error");
        }
      })();
    },
    [applyWorkspaceState, cancelPendingModelWrites, isTauriRuntime, notify]
  );

  const clearAllAgentWiring = useCallback(
    (mode: "restore" | "force", stopGateway: boolean) => {
      if (!isTauriRuntime) return;
      cancelPendingModelWrites();
      void (async () => {
        const seq = ++opSeqRef.current;
        try {
          const { invoke } = await import("@tauri-apps/api/core");
          const res = await invoke<{
            workspace: PoolWorkspaceState;
            cleared: string[];
            failed: string[];
          }>("clear_all_agent_wiring_cmd", { mode, stopGateway });
          if (seq >= appliedSeqRef.current) {
            appliedSeqRef.current = seq;
            selfEventGuardRef.current = markSelfEvent(selfEventGuardRef.current, Date.now());
            applyWorkspaceState(res.workspace);
          }
          if (res.failed.length > 0) {
            notify(
              t("pool.toast.clearSomeFailed", { cleared: res.cleared.length, failed: res.failed.length, names: res.failed.join(t("pool.probe.reasonSep")) }),
              "error"
            );
          } else {
            notify(t("pool.toast.clearAllDone", { count: res.cleared.length }), "success");
          }
        } catch (err) {
          notify(t("pool.toast.clearAllFailed", { err: localizeBackendError(err instanceof Error ? err.message : String(err)) }), "error");
        }
      })();
    },
    [applyWorkspaceState, cancelPendingModelWrites, isTauriRuntime, notify]
  );

  const repairAgentDrift = useCallback(
    async (agentId: TargetAgentId): Promise<boolean> => {
      setRawBindings((prev) =>
        prev.map((b) => {
          if (b.agentId !== agentId) return b;
          return {
            ...b,
            status: "bound",
            driftReason: undefined,
            restartHint: undefined,
            options: {
              ...b.options,
              dshDualCredsWritten:
                agentId === "dsh" ? true : b.options.dshDualCredsWritten,
            },
          };
        })
      );
      const agentName = rawBindings.find((b) => b.agentId === agentId)?.name ?? agentId;
      // 乐观更新先行、命令后到：必须返回 Promise 让调用方能真正等待，
      // 否则「一键修复」的并发守卫只是 400ms 定时器，后端请求仍在飞就能再次点击。
      // 失败时 syncWorkspaceCommand 会弹错误 toast 并 refreshWorkspace 回正乐观状态。
      const ok = await syncWorkspaceCommand("repair_agent_drift_cmd", { agentId });
      if (ok) notify(t("pool.toast.driftFixed", { name: agentName }), "success");
      return ok;
    },
    [notify, rawBindings, syncWorkspaceCommand]
  );

  const restartAgentClient = useCallback(
    async (agentId: TargetAgentId) => {
      if (restartingAgentId) return;
      const binding = rawBindingsRef.current.find((b) => b.agentId === agentId);
      const wasRunning = binding?.running ?? false;
      const agentName = binding?.name ?? agentId;
      setRestartingAgentId(agentId);
      // 乐观清掉重启提示；真实成功与否以后端返回为准
      setRawBindings((prev) =>
        prev.map((b) => {
          if (b.agentId !== agentId) return b;
          return {
            ...b,
            status: b.mountedPoolIds.length > 0 ? "bound" : "unbound",
            restartHint: undefined,
          };
        })
      );
      try {
        if (!isTauriRuntime) {
          notify(
            agentId === "opencode"
              ? t("pool.toast.opencodeTerminal")
              : t("pool.toast.restartedPreview", { action: wasRunning ? t("pool.toast.actionRestarted") : t("pool.toast.actionStarted"), name: agentName }),
            "info"
          );
          return;
        }
        const seq = ++opSeqRef.current;
        const { invoke } = await import("@tauri-apps/api/core");
        const ws = await invoke<PoolWorkspaceState>("restart_agent_client_cmd", { agentId });
        if (seq >= appliedSeqRef.current) {
          appliedSeqRef.current = seq;
          selfEventGuardRef.current = markSelfEvent(selfEventGuardRef.current, Date.now());
          applyWorkspaceState(ws);
        }
        if (agentId === "opencode") {
          notify(
            t("pool.toast.opencodeTerminalNoRestart"),
            "info"
          );
        } else if (agentId === "codex_desktop") {
          notify(
            t("pool.toast.codexRestarted", { action: wasRunning ? t("pool.toast.actionRestarted") : t("pool.toast.actionStarted") }),
            "success"
          );
        } else {
          notify(
            t("pool.toast.gatewayConfigApplied", { action: wasRunning ? t("pool.toast.actionRestarted") : t("pool.toast.actionStarted"), name: agentName }),
            "success"
          );
        }
      } catch (err) {
        notify(
          t("pool.toast.restartAgentFailed", { name: agentName, err: localizeBackendError(err instanceof Error ? err.message : String(err)) }),
          "error"
        );
        void refreshWorkspace();
      } finally {
        setRestartingAgentId(null);
      }
    },
    [applyWorkspaceState, isTauriRuntime, notify, refreshWorkspace, restartingAgentId]
  );

  const toggleAgentOption = useCallback(
    (agentId: TargetAgentId, key: keyof AgentBindingOptions) => {
      setRawBindings((prev) =>
        prev.map((b) => {
          if (b.agentId !== agentId) return b;
          const current = b.options[key];
          let nextVal: unknown;
          if (key === "opencodeSchemaVersion") {
            nextVal = current === "v1" ? "v2" : "v1";
          } else {
            nextVal = !current;
          }
          const nextOptions = { ...b.options, [key]: nextVal };
          let nextConfigPath = b.configPath;
          if (agentId === "claude_desktop" && key === "claudeIsolatedTwin") {
            nextConfigPath = nextVal
              ? "~/Library/Application Support/Claude-Qwitch-3p/configLibrary/"
              : "~/Library/Application Support/Claude-3p/configLibrary/";
          }
          return {
            ...b,
            configPath: nextConfigPath,
            options: nextOptions,
          };
        })
      );
      notify(t("pool.toast.agentOptionsUpdated"), "info");
      void syncWorkspaceCommand("toggle_agent_option_cmd", { agentId, key });
    },
    [notify, syncWorkspaceCommand]
  );

  const detectAgentEnvironment = useCallback(async () => {
    if (detectingAgents) return;
    setDetectingAgents(true);
    try {
      if (!isTauriRuntime) {
        notify(t("pool.toast.previewReDetected"), "info");
        return;
      }
      const seq = ++opSeqRef.current;
      const { invoke } = await import("@tauri-apps/api/core");
      // 必须等待后端探测完成再提示，避免「还没探测就说已完成」
      const ws = await invoke<PoolWorkspaceState>("detect_agent_environment_cmd");
      if (seq >= appliedSeqRef.current) {
        appliedSeqRef.current = seq;
        applyWorkspaceState(ws);
      }
      notify(
        t("pool.toast.reDetectedAgents", { count: ws.agentBindings.length }),
        "success"
      );
    } catch (err) {
      notify(
        t("pool.toast.reDetectFailed", { err: localizeBackendError(err instanceof Error ? err.message : String(err)) }),
        "error"
      );
    } finally {
      setDetectingAgents(false);
    }
  }, [applyWorkspaceState, detectingAgents, isTauriRuntime, notify]);

  // 轻量刷新各目标应用「运行中/未运行」状态（同步自动清除已关闭或已手动重启的「待重启生效」）
  const refreshAgentRunning = useCallback(() => {
    if (!isTauriRuntime) return;
    void (async () => {
      try {
        const { invoke } = await import("@tauri-apps/api/core");
        // 只取 6 个轻量状态：此前每 6 秒拉一次 200KB 全量快照（含进程探测与磁盘读），
        // 是停留在此页时的周期性卡顿来源。
        const states = await invoke<
          Array<{ agentId: TargetAgentId; running: boolean; clearedPendingRestart?: boolean }>
        >("detect_agent_running_cmd");
        setRawBindings((prev) => {
          let changed = false;
          const next = prev.map((b) => {
            const found = states.find((s) => s.agentId === b.agentId);
            if (!found) return b;
            const shouldClearRestart =
              b.status === "needs_restart" &&
              (Boolean(found.clearedPendingRestart) || !found.running);
            if (found.running === b.running && !shouldClearRestart) return b;
            changed = true;
            return {
              ...b,
              running: found.running,
              ...(shouldClearRestart
                ? { status: "bound" as const, restartHint: undefined }
                : {}),
            };
          });
          // 状态没变化时必须返回原引用，否则整页会跟着重渲染
          return changed ? next : prev;
        });
      } catch {
        /* ignore */
      }
    })();
  }, [isTauriRuntime]);

  const runPoolSimulation = useCallback(
    async (input: RunPoolSimulationInput): Promise<RunPoolSimulationResult> => {
      const now = Date.now();
      setNowMs(now);
      const pool = pools.find((p) => p.id === input.poolId) ?? pools[0];
      const incomingProtocol = getAgentIncomingProtocol(input.agentId);
      if (!pool) {
        const emptyTrace: RoutingTraceItem = {
          id: `tr-${safeRandomUuid()}`,
          timestamp: formatTimeHms(new Date(now)),
          agentId: input.agentId,
          poolId: input.poolId,
          poolName: input.poolId,
          incomingProtocol,
          upstreamProtocol: "openai_chat",
          requestedModel: input.modelId || "deepseek-v4-pro",
          finalAccountLabel: t("pool.label.noMembers"),
          finalToolId: "custom_api_key",
          finalModel: "—",
          status: "failed",
          cacheAffinityHit: false,
          ttftMs: 0,
          totalTokens: 0,
          attempts: [],
        };
        return { trace: emptyTrace };
      }
      const requestedModel =
        input.modelId ||
        pool.modelPolicies.find((mp) => mp.enabled)?.modelId ||
        pool.members[0]?.supportedModels[0] ||
        "deepseek-v4-pro";

      const collectEligibleForModel = (
        targetModel: string,
        collectAttempts: RoutingAttempt[]
      ): PoolMember[] => {
        const tierBuckets: Record<MemberTier, PoolMember[]> = {
          t1_primary: [],
          t2_backup: [],
          t3_fallback: [],
        };
        const { toolId: scopedTid, modelId: bareTarget } = splitScopedModelId(targetModel);

        for (const m of pool.members) {
          if (scopedTid && m.toolId !== scopedTid) continue;
          if (
            !m.supportedModels.some(
              (id) => id === targetModel || splitScopedModelId(id).modelId === bareTarget
            )
          ) {
            continue;
          }
          if (!m.enabled) continue;
          if (m.toolId === "custom_api_key" && !pool.fallbackApiKeyEnabled) continue;
          if (m.accountStatus === "risk_paused" || m.accountStatus === "expired") continue;
          if (typeof m.cooldownUntilMs === "number" && m.cooldownUntilMs > now) continue;
          // 码道不参与切号流程，桌面端活跃不影响它被调度
          if (pool.skipActiveClientAccount && m.isActiveOnClient && m.toolId !== "codearts") {
            collectAttempts.push({
              accountLabel: m.label,
              toolId: m.toolId,
              model: targetModel,
              tier: m.tier,
              outcome: "skipped_active",
              latencyMs: 1,
              detail: t("pool.sim.skipActiveHint"),
            });
            continue;
          }
          tierBuckets[m.tier].push(m);
        }

        return [
          ...sortMembersInTier(tierBuckets.t1_primary, pool.strategy, pool.todayRequests),
          ...sortMembersInTier(tierBuckets.t2_backup, pool.strategy, pool.todayRequests),
          ...sortMembersInTier(tierBuckets.t3_fallback, pool.strategy, pool.todayRequests),
        ];
      };

      const attempts: RoutingAttempt[] = [];
      let effectiveModel = requestedModel;
      let eligible = collectEligibleForModel(effectiveModel, attempts);
      const policy = pool.modelPolicies.find((mp) => mp.modelId === requestedModel);
      let usedExplicitFallback = false;

      if (eligible.length === 0 && policy?.fallbackModelId) {
        const fbAttempts: RoutingAttempt[] = [];
        const fbEligible = collectEligibleForModel(policy.fallbackModelId, fbAttempts);
        if (fbEligible.length > 0) {
          usedExplicitFallback = true;
          effectiveModel = policy.fallbackModelId;
          eligible = fbEligible;
          attempts.push(...fbAttempts);
        }
      }

      const affKey = `${pool.id}::${effectiveModel}::${input.sessionKey ?? "default"}`;
      const stickyMemberId =
        pool.affinityMode !== "off" ? sessionAffinityRef.current[affKey] : undefined;
      let affinityMatched = false;

      if (stickyMemberId) {
        const stickyIdx = eligible.findIndex((m) => m.id === stickyMemberId);
        if (stickyIdx >= 0) {
          affinityMatched = true;
          if (stickyIdx > 0) {
            const [sticky] = eligible.splice(stickyIdx, 1);
            eligible.unshift(sticky);
          }
        }
      }

      let cooledMemberId: string | undefined;
      let finalMember: PoolMember | undefined;
      let status: RoutingTraceItem["status"] = "success";

      if (eligible.length === 0) {
        status = "failed";
        attempts.push({
          accountLabel: pool.name,
          toolId: "custom_api_key",
          model: requestedModel,
          outcome: "429_cooldown",
          latencyMs: 12,
          detail: policy?.fallbackModelId
            ? t("pool.sim.noFallback", { requested: requestedModel, fallback: policy.fallbackModelId })
            : t("pool.sim.strictNoAccount", { model: requestedModel }),
        });
      } else if (input.failureMode === "429_first") {
        if (eligible.length >= 2) {
          const first = eligible[0];
          const second = eligible[1];
          cooledMemberId = first.id;
          finalMember = second;
          status = "failover_success";
          attempts.push({
            accountLabel: first.label,
            toolId: first.toolId,
            model: effectiveModel,
            tier: first.tier,
            outcome: "429_cooldown",
            latencyMs: 185,
            detail: t("pool.sim.first429", {
              tier: MEMBER_TIER_META[first.tier]?.shortLabel ?? first.tier,
              secs: pool.cooldownSeconds,
            }),
          });
          attempts.push({
            accountLabel: second.label,
            toolId: second.toolId,
            model: effectiveModel,
            tier: second.tier,
            outcome: "ok",
            latencyMs: second.lastLatencyMs ?? 560,
            detail: t("pool.sim.secondTookOver", {
              tier: MEMBER_TIER_META[second.tier]?.shortLabel ?? second.tier,
              model: effectiveModel,
              channel:
                second.channel === "rust_native"
                  ? t("pool.sim.channel.rust")
                  : second.channel === "api_key"
                    ? t("pool.sim.channel.apiKey")
                    : t("pool.sim.channel.bridge"),
            }),
          });
        } else {
          const only = eligible[0];
          cooledMemberId = only.id;
          // 检查是否配置了显式降级模型
          if (!usedExplicitFallback && policy?.fallbackModelId) {
            const fbList = collectEligibleForModel(policy.fallbackModelId, []);
            if (fbList.length > 0) {
              const fbTarget = fbList[0];
              finalMember = fbTarget;
              effectiveModel = policy.fallbackModelId;
              status = "failover_success";
              attempts.push({
                accountLabel: only.label,
                toolId: only.toolId,
                model: requestedModel,
                tier: only.tier,
                outcome: "429_cooldown",
                latencyMs: 180,
                detail: t("pool.sim.fallbackSwitched", { requested: requestedModel, fallback: effectiveModel }),
              });
              attempts.push({
                accountLabel: fbTarget.label,
                toolId: fbTarget.toolId,
                model: effectiveModel,
                tier: fbTarget.tier,
                outcome: "ok",
                latencyMs: fbTarget.lastLatencyMs ?? 520,
                detail: t("pool.sim.fallbackSuccess", { model: effectiveModel }),
              });
            } else {
              status = "failed";
              attempts.push({
                accountLabel: only.label,
                toolId: only.toolId,
                model: requestedModel,
                tier: only.tier,
                outcome: "429_cooldown",
                latencyMs: 180,
                detail: t("pool.sim.fallbackAlsoUnavailable", { requested: requestedModel }),
              });
            }
          } else {
            status = "failed";
            attempts.push({
              accountLabel: only.label,
              toolId: only.toolId,
              model: requestedModel,
              tier: only.tier,
              outcome: "429_cooldown",
              latencyMs: 180,
              detail: t("pool.sim.strictRefused", { requested: requestedModel }),
            });
          }
        }
      } else if (input.failureMode === "401_refresh") {
        const first = eligible[0];
        finalMember = first;
        status = "failover_success";
        attempts.push({
          accountLabel: first.label,
          toolId: first.toolId,
          model: effectiveModel,
          tier: first.tier,
          outcome: "401_refreshed",
          latencyMs: 190,
          detail: t("pool.sim.refresh401"),
        });
        attempts.push({
          accountLabel: first.label,
          toolId: first.toolId,
          model: effectiveModel,
          tier: first.tier,
          outcome: "ok",
          latencyMs: first.lastLatencyMs ?? 520,
          detail: t("pool.sim.retrySuccess", { model: effectiveModel }),
        });
      } else {
        const first = eligible[0];
        finalMember = first;
        status = usedExplicitFallback ? "failover_success" : "success";
        attempts.push({
          accountLabel: first.label,
          toolId: first.toolId,
          model: effectiveModel,
          tier: first.tier,
          outcome: "ok",
          latencyMs: first.lastLatencyMs ?? 540,
          detail: usedExplicitFallback
            ? t("pool.sim.fallbackTookOver", { model: effectiveModel })
            : affinityMatched
              ? t("pool.sim.cacheAffinity", { label: first.label })
              : t("pool.sim.matched", {
                  tier: MEMBER_TIER_META[first.tier]?.shortLabel ?? first.tier,
                  basis:
                    pool.strategy === "quota_first"
                      ? t("pool.sim.basis.quota")
                      : pool.strategy === "drain"
                        ? t("pool.sim.basis.drain")
                        : pool.strategy === "order"
                          ? t("pool.sim.basis.order")
                          : t("pool.sim.basis.rotation"),
                  model: effectiveModel,
                }),
        });
      }

      if (finalMember && pool.affinityMode !== "off") {
        sessionAffinityRef.current[`${pool.id}::${effectiveModel}::${input.sessionKey ?? "default"}`] =
          finalMember.id;
      }

      const upstreamProtocol: WireProtocolKind = finalMember
        ? getUpstreamModelProtocol(finalMember.toolId, effectiveModel)
        : "openai_chat";

      const totalLatency = attempts.reduce((sum, a) => sum + a.latencyMs, 0);
      const tokenEstimate = Math.max(1200, input.prompt.trim().length * 38 + 2400);

      const newTrace: RoutingTraceItem = {
        id: `tr-${safeRandomUuid()}`,
        timestamp: formatTimeHms(new Date(now)),
        agentId: input.agentId,
        poolId: pool.id,
        poolName: pool.name,
        incomingProtocol,
        upstreamProtocol,
        requestedModel,
        finalAccountLabel: finalMember?.label ?? t("pool.label.noMembers"),
        finalToolId: finalMember?.toolId ?? "custom_api_key",
        finalModel: finalMember ? effectiveModel : "—",
        status,
        cacheAffinityHit: Boolean(finalMember) && affinityMatched && input.failureMode === "none",
        ttftMs: totalLatency,
        totalTokens: tokenEstimate,
        attempts,
      };

      const notifyForTrace = (trace: RoutingTraceItem) => {
        notify(
          trace.status === "failover_success"
            ? t("pool.toast.routeTestFailover", {
                label: trace.finalAccountLabel,
                model: trace.finalModel,
              })
            : trace.status === "success"
              ? t("pool.toast.routeTestSuccess", {
                  label: trace.finalAccountLabel,
                  model: trace.finalModel,
                  latency: trace.ttftMs,
                })
              : t("pool.toast.routeTestStrictFailed", { model: trace.requestedModel }),
          trace.status === "failed"
            ? "error"
            : trace.status === "failover_success"
              ? "warning"
              : "success"
        );
      };

      // 浏览器 Mock 模式没有后端，保留本地推演作为唯一数据源。
      if (!isTauriRuntime) {
        setTraces((prev) => [newTrace, ...prev]);
        setPools((prev) =>
          prev.map((p) => {
            if (p.id !== pool.id) return p;
            return {
              ...p,
              todayRequests: p.todayRequests + 1,
              todayFailovers:
                status === "failover_success" ? p.todayFailovers + 1 : p.todayFailovers,
              members: p.members.map((m) =>
                cooledMemberId && m.id === cooledMemberId
                  ? { ...m, cooldownUntilMs: now + p.cooldownSeconds * 1000 }
                  : m
              ),
            };
          })
        );
        setRawBindings((prev) =>
          prev.map((b) =>
            b.agentId === input.agentId ? { ...b, lastHitAt: t("pool.label.justNow") } : b
          )
        );
        notifyForTrace(newTrace);
        return {
          trace: newTrace,
          cooledMemberId,
        };
      }

      // 真机（Tauri）下后端 `run_simulation` 与真实路由共用同一套候选筛选、
      // 运行时冷却、disabled 状态与桌面端活跃探测，必须以后端返回为唯一真源；
      // 本地推演只用于浏览器 Mock，且仅在后端命令失败时作为兜底展示。
      try {
        const { invoke } = await import("@tauri-apps/api/core");
        const res = await invoke<RunPoolSimulationResult>("run_pool_simulation_cmd", {
          input: {
            agentId: input.agentId,
            poolId: input.poolId,
            modelId: input.modelId,
            prompt: input.prompt,
            failureMode: input.failureMode,
            sessionKey: input.sessionKey ?? null,
          },
        });
        notifyForTrace(res.trace);
        void refreshWorkspace();
        return res;
      } catch (err) {
        notify(
          t("pool.toast.simulationPersistFailed", {
            err: localizeBackendError(err instanceof Error ? err.message : String(err)),
          }),
          "error"
        );
        void refreshWorkspace();
        return {
          trace: newTrace,
          cooledMemberId,
        };
      }
    },
    [isTauriRuntime, notify, pools, refreshWorkspace]
  );

  const getAgentToolModelOptions = useCallback(
    (toolId: string) => getCatalogModelsForTool(toolId, candidates),
    [candidates]
  );

  const getAgentPrimaryPool = useCallback(
    (agentId: TargetAgentId): AccountPool | null => {
      const binding = rawBindings.find((b) => b.agentId === agentId);
      const firstId = binding?.mountedPoolIds[0];
      if (!firstId) return null;
      return pools.find((p) => p.id === firstId) ?? null;
    },
    [pools, rawBindings]
  );

  const getAgentToolEnabledModelIds = useCallback(
    (agentId: TargetAgentId, toolId: string): string[] => {
      // 读 ref 而不是 state：批量复制在同一 tick 内连续「设置来源 → 复制」，
      // state 尚未重新渲染，读 state 会拿到空集合导致整批静默失败。
      // refs 在每次 setter 里同步更新，且每帧与 state 对齐。
      const binding = rawBindingsRef.current.find((b) => b.agentId === agentId);
      if (!binding) return [];
      const mountedPools = binding.mountedPoolIds
        .map((id) => poolsRef.current.find((p) => p.id === id))
        .filter((p): p is AccountPool => Boolean(p && p.enabled));
      const enabled = new Set<string>();
      for (const pool of mountedPools) {
        const enabledPolicyIds = new Set(
          pool.modelPolicies.filter((mp) => mp.enabled).map((mp) => mp.modelId)
        );
        const toolMembers = pool.members.filter((m) => m.toolId === toolId);
        for (const m of toolMembers) {
          for (const rawMid of m.supportedModels) {
            const { toolId: scopedTid, modelId: bare } = splitScopedModelId(rawMid);
            if (scopedTid && scopedTid !== toolId) continue;
            if (
              enabledPolicyIds.has(rawMid) ||
              enabledPolicyIds.has(formatScopedModelId(toolId, bare)) ||
              (!scopedTid && enabledPolicyIds.has(bare))
            ) {
              enabled.add(bare);
            }
          }
        }
      }
      return Array.from(enabled);
    },
    []
  );

  const getAgentToolAccounts = useCallback(
    (agentId: TargetAgentId, toolId: string): PoolMember[] => {
      const binding = rawBindings.find((b) => b.agentId === agentId);
      const boundPoolId = binding?.mountedPoolIds[0];
      const sourcePool =
        (boundPoolId ? pools.find((p) => p.id === boundPoolId) : undefined) ??
        pools.find((p) => p.id === DEFAULT_PLAN_ID) ??
        pools[0];
      const result: PoolMember[] = [];
      const seenAccIds = new Set<string>();
      if (sourcePool) {
        const sortedMembers = [...sourcePool.members]
          .filter((m) => m.toolId === toolId)
          .sort((a, b) => a.priority - b.priority);
        for (const m of sortedMembers) {
          if (seenAccIds.has(m.accountId)) continue;
          seenAccIds.add(m.accountId);
          result.push(m);
        }
      }
      let nextPrio = result.reduce((max, m) => Math.max(max, m.priority), 0) + 1;
      for (const cand of candidates) {
        if (cand.toolId !== toolId || seenAccIds.has(cand.accountId)) continue;
        seenAccIds.add(cand.accountId);
        result.push({
          id: `cand-${agentId}-${cand.accountId}`,
          accountId: cand.accountId,
          toolId: cand.toolId,
          label: cand.label,
          uidMasked: cand.uidMasked,
          supportedModels: candidateScopedModels(cand),
          tier: cand.toolId === "custom_api_key" ? "t3_fallback" : "t1_primary",
          channel: cand.channel,
          enabled: true,
          priority: nextPrio++,
          quotaPercent: cand.quotaPercent,
          quotaText: cand.quotaText,
        quotaTextKey: cand.quotaTextKey,
        quotaTextParams: cand.quotaTextParams,
          isActiveOnClient: cand.isActiveOnClient,
          accountStatus: cand.accountStatus,
          codeArtsMode: cand.codeArtsMode,
          lastLatencyMs: 540,
        });
      }
      return result;
    },
    [candidates, pools, rawBindings]
  );

  const setAgentToolModels = useCallback(
    (
      agentId: TargetAgentId,
      toolId: string,
      modelIds: string[],
      opts?: {
        preferredDefaultModelId?: string | null;
        silent?: boolean;
        /** 由调用方统一提交（批量命令），本次只更新前端状态 */
        skipWrite?: boolean;
        enableListed?: boolean;
      }
    ) => {
      const enableListed = opts?.enableListed ?? !opts?.skipWrite;
      const uniqueBare = Array.from(
        new Set(modelIds.map((m) => splitScopedModelId(m).modelId).filter(Boolean))
      );
      const scopedList = uniqueBare.map((bare) => formatScopedModelId(toolId, bare));

      const { planId, nextPools, nextBindings } = resolveOrEnsureTargetPlanForAgent(
        poolsRef.current,
        rawBindingsRef.current,
        candidates,
        agentId
      );

      const updatedPools = nextPools.map((p) =>
        p.id === planId ? applyToolModelPlanToPool(p, toolId, scopedList, enableListed) : p
      );

      // 复制方案时希望「默认模型也一起搬过去」：这里直接接受调用方的偏好，
      // 避免再补一次 setAgentDefaultToolModel（那会多下发一次只含单个模型的写命令）
      const preferred = opts?.preferredDefaultModelId ?? null;
      const preferredKey =
        preferred && uniqueBare.includes(preferred)
          ? makeDefaultModelKey(planId, formatScopedModelId(toolId, preferred))
          : null;

      let computedDefaultKey: string | null = null;
      const updatedBindings: AgentBinding[] = nextBindings.map((b) => {
        if (b.agentId !== agentId) return b;
        const validDefault =
          preferredKey ??
          resolveValidDefaultModelKey(
            agentId,
            [planId],
            b.defaultModelKey,
            updatedPools
          );
        computedDefaultKey = validDefault;
        const needsRestart =
          b.running && b.requiresRestartOnGatewayChange === true;
        const nextStatus = resolveBindingStatusAfterModelChange(b);
        return {
          ...b,
          mountedPoolIds: [planId],
          defaultModelKey: validDefault,
          status: nextStatus,
          driftReason: undefined,
          restartHint: !needsRestart
            ? undefined
            : agentId === "claude_desktop"
              ? t("pool.hint.claudeCatalogRestart")
              : agentId === "codex_desktop"
                ? t("pool.hint.codexCatalogModels")
                : undefined,
          options: {
            ...b.options,
            dshDualCredsWritten:
              agentId === "dsh" ? true : b.options.dshDualCredsWritten,
          },
        };
      });

      poolsRef.current = updatedPools;
      rawBindingsRef.current = updatedBindings;
      setPools(updatedPools);
      setRawBindings(updatedBindings);

      const toolLabel = getToolBrandMeta(toolId).name;
      if (opts?.skipWrite) return;
      queueModelWrite({
        agentId,
        toolId,
        modelIds: uniqueBare,
        defaultModelKey: computedDefaultKey,
        message:
          scopedList.length === 0
            ? t("pool.toast.modelsCleared", { tool: toolLabel })
            : t("pool.toast.modelsOpened", { tool: toolLabel, count: scopedList.length }),
        silent: opts?.silent,
        enableListed,
      });
    },
    [candidates, queueModelWrite]
  );

  const selectAllAgentToolModels = useCallback(
    (agentId: TargetAgentId, toolId: string, filterModelIds?: string[]) => {
      const options = getCatalogModelsForTool(toolId, candidates);
      const targetIds = filterModelIds
        ? filterModelIds
        : options.map((o) => o.id);
      const current = getAgentToolEnabledModelIds(agentId, toolId);
      const merged = filterModelIds
        ? Array.from(new Set([...current, ...targetIds]))
        : targetIds;
      setAgentToolModels(agentId, toolId, merged);
    },
    [candidates, getAgentToolEnabledModelIds, setAgentToolModels]
  );

  const selectLowRateAgentToolModels = useCallback(
    (agentId: TargetAgentId, toolId: string) => {
      const options = getCatalogModelsForTool(toolId, candidates);
      const lowRate = options
        .filter(
          (o) =>
            !splitModelTierId(o.id).tierKey &&
            (o.isFree ||
              (typeof o.creditMultiplier === "number" && o.creditMultiplier <= 0.25) ||
              /flash|turbo|mini|fast/i.test(o.id))
        )
        .map((o) => o.id);
      if (lowRate.length === 0) {
        notify(t("pool.toast.lowRateKept"), "info");
        setAgentToolModels(
          agentId,
          toolId,
          options.slice(0, 2).map((o) => o.id)
        );
        return;
      }
      setAgentToolModels(agentId, toolId, lowRate);
    },
    [candidates, notify, setAgentToolModels]
  );

  const invertAgentToolModels = useCallback(
    (agentId: TargetAgentId, toolId: string, scopeModelIds?: string[]) => {
      const options = getCatalogModelsForTool(toolId, candidates);
      const scope = new Set(scopeModelIds ?? options.map((o) => o.id));
      const current = new Set(getAgentToolEnabledModelIds(agentId, toolId));
      const next: string[] = [];
      for (const opt of options) {
        if (scope.has(opt.id)) {
          // 反选与全选/低倍率保持一致：跳过 @max 高消耗 1M 档位，避免误批开
          if (splitModelTierId(opt.id).tierKey) {
            if (current.has(opt.id)) next.push(opt.id);
            continue;
          }
          if (!current.has(opt.id)) next.push(opt.id);
        } else if (current.has(opt.id)) {
          next.push(opt.id);
        }
      }
      setAgentToolModels(agentId, toolId, next);
    },
    [candidates, getAgentToolEnabledModelIds, setAgentToolModels]
  );

  const clearAgentToolModels = useCallback(
    (agentId: TargetAgentId, toolId: string) => {
      setAgentToolModels(agentId, toolId, []);
    },
    [setAgentToolModels]
  );

  const setAgentDefaultToolModel = useCallback(
    (agentId: TargetAgentId, toolId: string, modelId: string) => {
      const bare = splitScopedModelId(modelId).modelId;
      const currentEnabled = getAgentToolEnabledModelIds(agentId, toolId);
      const nextModels = currentEnabled.includes(bare)
        ? currentEnabled
        : [...currentEnabled, bare];

      const { planId, nextPools, nextBindings } = resolveOrEnsureTargetPlanForAgent(
        poolsRef.current,
        rawBindingsRef.current,
        candidates,
        agentId
      );
      const scopedDefault = formatScopedModelId(toolId, bare);
      const nextDefaultKey = makeDefaultModelKey(planId, scopedDefault);

      const scopedList = nextModels.map((id) => formatScopedModelId(toolId, id));
      const updatedPools = nextPools.map((p) => {
        if (p.id !== planId) return p;
        const nextMembers = p.members.map((m) =>
          m.toolId === toolId ? { ...m, supportedModels: scopedList } : m
        );
        const existingPolicies = p.modelPolicies.filter(
          (mp) => splitScopedModelId(mp.modelId).toolId !== toolId
        );
        const toolPolicies = scopedList.map((scopedId) => {
          const prev = p.modelPolicies.find((mp) => mp.modelId === scopedId);
          return prev
            ? { ...prev, enabled: true }
            : {
                modelId: scopedId,
                enabled: true,
                fallbackModelId: null,
                claudeAliasId: buildClaudeModelAlias(p.slug, scopedId),
              };
        });
        return {
          ...p,
          members: nextMembers,
          modelPolicies: syncPoolModelPolicies(p.slug, nextMembers, [
            ...existingPolicies,
            ...toolPolicies,
          ]),
        };
      });

      const updatedBindings: AgentBinding[] = nextBindings.map((b) => {
        if (b.agentId !== agentId) return b;
        const nextStatus = resolveBindingStatusAfterModelChange(b);
        return {
          ...b,
          mountedPoolIds: [planId],
          defaultModelKey: nextDefaultKey,
          status: nextStatus,
        };
      });

      poolsRef.current = updatedPools;
      rawBindingsRef.current = updatedBindings;
      setPools(updatedPools);
      setRawBindings(updatedBindings);

      const toolLabel = getToolBrandMeta(toolId).name;
      notify(t("pool.toast.defaultModelSet", { tool: toolLabel, model: bare }), "success");

      cancelPendingModelWrites(agentId, toolId);
      void (async () => {
        await flushModelWrites();
        await syncWorkspaceCommand("set_agent_tool_models_cmd", {
          agentId,
          toolId,
          modelIds: nextModels,
          defaultModelKey: nextDefaultKey,
          enableListed: true,
        });
      })();
    },
    [cancelPendingModelWrites, candidates, flushModelWrites, getAgentToolEnabledModelIds, notify, syncWorkspaceCommand]
  );

  const commitAgentToolAccountSchedule = useCallback(
    (
      agentId: TargetAgentId,
      toolId: string,
      transformToolMembers: (toolMembers: PoolMember[]) => PoolMember[],
      patch?: {
        strategy?: AccountPool["strategy"];
        skipActiveClientAccount?: boolean;
        cooldownSeconds?: number;
      },
      toastMsg?: string
    ) => {
      const wasUnbound =
        (rawBindingsRef.current.find((b) => b.agentId === agentId)?.mountedPoolIds.length ?? 0) === 0;
      const { planId, nextPools, nextBindings } = resolveOrEnsureTargetPlanForAgent(
        poolsRef.current,
        rawBindingsRef.current,
        candidates,
        agentId
      );

      let orderedAccIds: string[] = [];
      let enabledAccIds: string[] = [];

      const updatedPools = nextPools.map((p) => {
        if (p.id !== planId) return p;
        const currentToolMembers = p.members
          .filter((m) => m.toolId === toolId)
          .sort((a, b) => a.priority - b.priority);
        const nextToolMembers = transformToolMembers(currentToolMembers);
        orderedAccIds = nextToolMembers.map((m) => m.accountId);
        enabledAccIds = nextToolMembers
          .filter((m) => m.enabled)
          .map((m) => m.accountId);

        const toolPrioritySlots = currentToolMembers
          .map((m) => m.priority)
          .sort((a, b) => a - b);
        const updatedByAcc = new Map<string, PoolMember>();
        nextToolMembers.forEach((m, idx) => {
          updatedByAcc.set(m.accountId, {
            ...m,
            priority: toolPrioritySlots[idx] ?? p.members.length + idx + 1,
          });
        });

        const nextMembers = p.members
          .map((m) => (m.toolId === toolId ? (updatedByAcc.get(m.accountId) ?? m) : m))
          .sort((a, b) => a.priority - b.priority);

        return {
          ...p,
          ...(patch?.strategy !== undefined ? { strategy: patch.strategy } : {}),
          ...(patch?.skipActiveClientAccount !== undefined
            ? { skipActiveClientAccount: patch.skipActiveClientAccount }
            : {}),
          ...(patch?.cooldownSeconds !== undefined
            ? { cooldownSeconds: patch.cooldownSeconds }
            : {}),
          members: nextMembers,
        };
      });

      poolsRef.current = updatedPools;
      setPools(updatedPools);
      if (!wasUnbound) {
        rawBindingsRef.current = nextBindings;
        setRawBindings(nextBindings);
      }

      if (toastMsg) {
        notify(toastMsg, "success");
      }

      void (async () => {
        await flushModelWrites();
        await syncWorkspaceCommand("update_agent_tool_schedule_cmd", {
          agentId,
          toolId,
          orderedAccountIds: orderedAccIds,
          enabledAccountIds: enabledAccIds,
          strategy: patch?.strategy ?? null,
          skipActiveClientAccount: patch?.skipActiveClientAccount ?? null,
          cooldownSeconds: patch?.cooldownSeconds ?? null,
        });
      })();
    },
    [candidates, flushModelWrites, notify, syncWorkspaceCommand]
  );

  const promoteAgentToolPrimaryAccount = useCallback(
    (agentId: TargetAgentId, toolId: string, accountId: string) => {
      commitAgentToolAccountSchedule(
        agentId,
        toolId,
        (list) => {
          const target = list.find((m) => m.accountId === accountId);
          if (!target) return list;
          const rest = list.filter((m) => m.accountId !== accountId);
          return [{ ...target, enabled: true }, ...rest];
        },
        undefined,
        t("pool.toast.primarySwitched")
      );
    },
    [commitAgentToolAccountSchedule]
  );

  const reorderAgentToolAccount = useCallback(
    (agentId: TargetAgentId, toolId: string, accountId: string, direction: "up" | "down") => {
      commitAgentToolAccountSchedule(agentId, toolId, (list) => {
        const idx = list.findIndex((m) => m.accountId === accountId);
        if (idx === -1) return list;
        const swapIdx = direction === "up" ? idx - 1 : idx + 1;
        if (swapIdx < 0 || swapIdx >= list.length) return list;
        const copy = [...list];
        const tmp = copy[idx];
        copy[idx] = copy[swapIdx];
        copy[swapIdx] = tmp;
        return copy;
      });
    },
    [commitAgentToolAccountSchedule]
  );

  const toggleAgentToolAccountEnabled = useCallback(
    (agentId: TargetAgentId, toolId: string, accountId: string) => {
      commitAgentToolAccountSchedule(agentId, toolId, (list) =>
        list.map((m) =>
          m.accountId === accountId ? { ...m, enabled: !m.enabled } : m
        )
      );
    },
    [commitAgentToolAccountSchedule]
  );

  const setAllAgentToolAccountsEnabled = useCallback(
    (agentId: TargetAgentId, toolId: string, onlyPrimary: boolean) => {
      commitAgentToolAccountSchedule(
        agentId,
        toolId,
        (list) =>
          list.map((m, idx) => ({
            ...m,
            enabled: onlyPrimary ? idx === 0 : true,
          })),
        undefined,
        onlyPrimary ? t("pool.toast.primaryOnly") : t("pool.toast.allAccountsEnabled")
      );
    },
    [commitAgentToolAccountSchedule]
  );

  const sortAgentToolAccountsByQuota = useCallback(
    (agentId: TargetAgentId, toolId: string) => {
      commitAgentToolAccountSchedule(
        agentId,
        toolId,
        (list) =>
          // 余额型与积分/次数型订阅均按后端给的 quotaSortValue（绝对剩余额度）降序，
          // 百分比窗口型（如 Codex 5h/7d）的 quotaSortValue 为剩余百分比；
          // 同值时再以 quotaPercent、priority 兜底。
          [...list].sort(
            (a, b) =>
              (b.quotaSortValue ?? b.quotaPercent) -
                (a.quotaSortValue ?? a.quotaPercent) ||
              b.quotaPercent - a.quotaPercent ||
              a.priority - b.priority
          ),
        undefined,
        t("pool.toast.reorderedByQuota")
      );
    },
    [commitAgentToolAccountSchedule]
  );

  const updateAgentToolRoutingOptions = useCallback(
    (
      agentId: TargetAgentId,
      toolId: string,
      patch: {
        strategy?: AccountPool["strategy"];
        skipActiveClientAccount?: boolean;
        cooldownSeconds?: number;
      }
    ) => {
      commitAgentToolAccountSchedule(
        agentId,
        toolId,
        (list) => list,
        patch,
        t("pool.toast.scheduleSaved")
      );
    },
    [commitAgentToolAccountSchedule]
  );

  const syncToolScheduleToAllAgents = useCallback(
    (sourceAgentId: TargetAgentId, toolId: string) => {
      const sourceOrder = getAgentToolAccounts(sourceAgentId, toolId);
      const orderedIds = sourceOrder.map((m) => m.accountId);
      const enabledSet = new Set(sourceOrder.filter((m) => m.enabled).map((m) => m.accountId));
      // 只同步到**已绑定**的 Agent，且只同步该工具的账号队列顺位与启用状态，
      // 不覆盖目标 Agent 各自的整池调度策略 / 跳过客户端活跃号 / 冷却时间。
      const allAgents = agentBindings
        .filter((b) => b.status !== "unbound" && b.agentId !== sourceAgentId)
        .map((b) => b.agentId);
      let syncedCount = 0;
      for (const targetAgentId of allAgents) {
        commitAgentToolAccountSchedule(targetAgentId, toolId, (list) => {
          const byId = new Map(list.map((m) => [m.accountId, m]));
          const sorted: PoolMember[] = [];
          for (const aid of orderedIds) {
            const found = byId.get(aid);
            if (found) {
              sorted.push({ ...found, enabled: enabledSet.has(aid) });
              byId.delete(aid);
            }
          }
          for (const rem of byId.values()) {
            sorted.push(rem);
          }
          return sorted;
        });
        syncedCount += 1;
      }
      if (syncedCount === 0) {
        notify(t("pool.toast.scheduleSyncNoTargets"), "info");
        return;
      }
      notify(
        t("pool.toast.scheduleSyncedAll", { tool: getToolBrandMeta(toolId).name }),
        "success"
      );
    },
    [
      agentBindings,
      commitAgentToolAccountSchedule,
      getAgentToolAccounts,
      notify,
    ]
  );

  /** 某个 Agent 已经有账号调度方案的订阅工具集合（专属号池里存在该工具的账号）。 */
  const getAgentScheduledToolIds = useCallback(
    (agentId: TargetAgentId): string[] => {
      const binding = rawBindings.find((b) => b.agentId === agentId);
      const boundPoolId = binding?.mountedPoolIds[0];
      const sourcePool =
        (boundPoolId ? pools.find((p) => p.id === boundPoolId) : undefined) ??
        pools.find((p) => p.id === DEFAULT_PLAN_ID) ??
        pools[0];
      if (!sourcePool) return [];
      const toolIds = new Set<string>();
      for (const m of sourcePool.members) {
        if (m.toolId) toolIds.add(m.toolId);
      }
      return Array.from(toolIds);
    },
    [pools, rawBindings]
  );

  /**
   * 把源 Agent 在**全部订阅**上的账号顺位/启用状态写入一组目标 Agent。
   *
   * 「同步到全部 Agent」原本只覆盖当前选中的那个订阅，4~5 个订阅下要逐个点一遍；
   * 这里一次遍历完成。每个目标 Agent 只下发**一条** batch 命令——逐条调用单工具
   * 命令时，N 个 Agent × M 个订阅就是 N×M 次 workspace 重建（每次 ~36ms + 200KB）。
   * `includePoolPolicy` 为 true 时连整池策略 / 跳过活跃号 / 冷却一起下发，默认不覆盖。
   */
  const applyAllToolScheduleSync = useCallback(
    (
      sourceAgentId: TargetAgentId,
      targetAgentIds: TargetAgentId[],
      opts?: { includePoolPolicy?: boolean }
    ): { agents: number; plans: number; toolIds: string[] } => {
      const toolIds = getAgentScheduledToolIds(sourceAgentId);
      if (toolIds.length === 0) return { agents: 0, plans: 0, toolIds };

      // 源队列快照：顺位 + 启用集合
      const sourceQueues = new Map<string, { ordered: string[]; enabled: Set<string> }>();
      for (const toolId of toolIds) {
        const list = getAgentToolAccounts(sourceAgentId, toolId);
        if (list.length === 0) continue;
        sourceQueues.set(toolId, {
          ordered: list.map((m) => m.accountId),
          enabled: new Set(list.filter((m) => m.enabled).map((m) => m.accountId)),
        });
      }
      if (sourceQueues.size === 0) return { agents: 0, plans: 0, toolIds: [] };

      const includePolicy = opts?.includePoolPolicy === true;
      const sourceBinding = rawBindingsRef.current.find((b) => b.agentId === sourceAgentId);
      const sourcePool =
        (sourceBinding?.mountedPoolIds[0]
          ? poolsRef.current.find((p) => p.id === sourceBinding.mountedPoolIds[0])
          : undefined) ??
        poolsRef.current.find((p) => p.id === DEFAULT_PLAN_ID) ??
        poolsRef.current[0];
      const policyPatch =
        includePolicy && sourcePool
          ? {
              strategy: sourcePool.strategy,
              skipActiveClientAccount: sourcePool.skipActiveClientAccount,
              cooldownSeconds: sourcePool.cooldownSeconds,
            }
          : undefined;

      let workPools = poolsRef.current;
      let workBindings = rawBindingsRef.current;
      const batches: Array<{
        targetAgentId: TargetAgentId;
        entries: AgentToolScheduleEntry[];
      }> = [];

      for (const targetAgentId of targetAgentIds) {
        if (targetAgentId === sourceAgentId) continue;
        const mat = resolveOrEnsureTargetPlanForAgent(
          workPools,
          workBindings,
          candidates,
          targetAgentId
        );
        workPools = mat.nextPools;
        workBindings = mat.nextBindings;

        const targetPlan = workPools.find((p) => p.id === mat.planId);
        if (!targetPlan) continue;

        const entries: AgentToolScheduleEntry[] = [];
        let members = targetPlan.members;
        for (const [toolId, queue] of sourceQueues) {
          const current = members
            .filter((m) => m.toolId === toolId)
            .sort((a, b) => a.priority - b.priority);
          if (current.length === 0) continue;
          const byId = new Map(current.map((m) => [m.accountId, m]));
          const next: PoolMember[] = [];
          for (const accountId of queue.ordered) {
            const found = byId.get(accountId);
            if (found) {
              next.push({ ...found, enabled: queue.enabled.has(accountId) });
              byId.delete(accountId);
            }
          }
          // 目标侧多出来的账号排在后面（不丢账号，只是顺位下沉）
          for (const remaining of byId.values()) next.push(remaining);
          const prioritySlots = current.map((m) => m.priority).sort((a, b) => a - b);
          const byAcc = new Map<string, PoolMember>(
            next.map((m, idx) => [
              m.accountId,
              { ...m, priority: prioritySlots[idx] ?? targetPlan.members.length + idx + 1 },
            ])
          );
          members = members
            .map((m) => (m.toolId === toolId ? (byAcc.get(m.accountId) ?? m) : m))
            .sort((a, b) => a.priority - b.priority);
          entries.push({
            toolId,
            orderedAccountIds: next.map((m) => m.accountId),
            enabledAccountIds: next.filter((m) => m.enabled).map((m) => m.accountId),
          });
        }
        if (entries.length === 0) continue;

        const nextPlan: AccountPool = { ...targetPlan, ...(policyPatch ?? {}), members };
        workPools = workPools.map((p) => (p.id === mat.planId ? nextPlan : p));
        batches.push({ targetAgentId, entries });
      }

      if (batches.length === 0) return { agents: 0, plans: 0, toolIds };

      poolsRef.current = workPools;
      setPools(workPools);
      rawBindingsRef.current = workBindings;
      setRawBindings(workBindings);

      void (async () => {
        await flushModelWrites();
        for (const batch of batches) {
          await syncWorkspaceCommand("update_agent_tool_schedule_batch_cmd", {
            agentId: batch.targetAgentId,
            entries: batch.entries,
            strategy: policyPatch?.strategy ?? null,
            skipActiveClientAccount: policyPatch?.skipActiveClientAccount ?? null,
            cooldownSeconds: policyPatch?.cooldownSeconds ?? null,
          });
        }
      })();

      return {
        agents: batches.length,
        plans: batches.reduce((sum, b) => sum + b.entries.length, 0),
        toolIds: Array.from(sourceQueues.keys()),
      };
    },
    [
      candidates,
      flushModelWrites,
      getAgentScheduledToolIds,
      getAgentToolAccounts,
      syncWorkspaceCommand,
    ]
  );

  /** 把当前 Agent 全部订阅的账号顺位同步到其余已绑定 Agent（返回被同步的 Agent 数）。 */
  const syncAllToolSchedulesToAllAgents = useCallback(
    (sourceAgentId: TargetAgentId, opts?: { includePoolPolicy?: boolean }): number => {
      const targets = agentBindings
        .filter((b) => b.status !== "unbound" && b.agentId !== sourceAgentId)
        .map((b) => b.agentId);
      if (targets.length === 0) {
        notify(t("pool.toast.scheduleSyncNoTargets"), "info");
        return 0;
      }
      const result = applyAllToolScheduleSync(sourceAgentId, targets, opts);
      if (result.agents === 0) {
        notify(t("pool.toast.noSchedulesCurrent"), "info");
        return 0;
      }
      notify(
        t("pool.toast.schedulesSyncedAll", {
          tools: result.toolIds.length,
          agents: result.agents,
          plans: result.plans,
        }),
        "success"
      );
      return result.agents;
    },
    [agentBindings, applyAllToolScheduleSync, notify]
  );

  /** 把一个 Agent 全部订阅的账号顺位复制给另一个 Agent（返回写入的方案数）。 */
  const copyAgentAllToolSchedules = useCallback(
    (fromAgentId: TargetAgentId, toAgentId: TargetAgentId): number => {
      if (fromAgentId === toAgentId) return 0;
      const result = applyAllToolScheduleSync(fromAgentId, [toAgentId]);
      if (result.agents === 0) {
        notify(t("pool.toast.sourceNoSchedules"), "info");
        return 0;
      }
      const fromName = rawBindings.find((b) => b.agentId === fromAgentId)?.name ?? fromAgentId;
      const toName = rawBindings.find((b) => b.agentId === toAgentId)?.name ?? toAgentId;
      notify(
        t("pool.toast.schedulesCopied", { from: fromName, to: toName, count: result.plans }),
        "success"
      );
      return result.plans;
    },
    [applyAllToolScheduleSync, notify, rawBindings]
  );

  /** 某个 Agent 当前在哪些订阅工具上配过模型（方案覆盖的工具集合）。 */
  const getAgentConfiguredToolIds = useCallback(
    (agentId: TargetAgentId): string[] => {
      const toolIds = new Set<string>();
      for (const c of candidates) toolIds.add(c.toolId);
      for (const p of pools) {
        for (const m of p.members) toolIds.add(m.toolId);
      }
      return Array.from(toolIds).filter(
        (toolId) => getAgentToolEnabledModelIds(agentId, toolId).length > 0
      );
    },
    [candidates, getAgentToolEnabledModelIds, pools]
  );

  /**
   * 从一个 Agent 复制同一工具的模型方案到另一个 Agent。
   *
   * 模型勾选本身是「每个 Agent 自己的专属号池」上的字段，新挂载一个 Agent 时
   * 它必然是空的，用户只能把同一批模型重新勾一遍。这里把「勾选集合 + 默认模型」
   * 作为一个整体方案复制过去，复制后仍然走原有的 debounce 写命令落盘。
   */
  /**
   * 解析「把 from 的方案套到 to」所需的最小信息（模型集合 + 默认模型）。
   *
   * 单订阅复制与批量复制共用这段逻辑，批量侧据此拼装一次 batch 命令。
   */
  const resolveAgentToolModelPlan = useCallback(
    (
      fromAgentId: TargetAgentId,
      toAgentId: TargetAgentId,
      toolId: string
    ): { models: string[]; defaultModelId: string | null } | null => {
      if (fromAgentId === toAgentId) return null;
      const sourceModels = getAgentToolEnabledModelIds(fromAgentId, toolId);
      if (sourceModels.length === 0) return null;
      const catalog = new Set(
        getCatalogModelsForTool(toolId, candidates).map((m) => m.id)
      );
      const models = catalog.size
        ? sourceModels.filter((id) => catalog.has(id))
        : sourceModels;
      if (models.length === 0) return null;
      const sourceDefaultKey = rawBindingsRef.current.find((b) => b.agentId === fromAgentId)
        ?.defaultModelKey;
      let defaultModelId: string | null = null;
      if (sourceDefaultKey) {
        const rawModelKey = sourceDefaultKey.split("::")[1] ?? sourceDefaultKey;
        const parsed = splitScopedModelId(rawModelKey);
        const candidate =
          parsed.toolId === null || parsed.toolId === toolId ? parsed.modelId : null;
        if (candidate && models.includes(candidate)) {
          defaultModelId = candidate;
        }
      }
      return { models, defaultModelId };
    },
    [candidates, getAgentToolEnabledModelIds]
  );

  const copyAgentToolModelPlan = useCallback(
    (
      fromAgentId: TargetAgentId,
      toAgentId: TargetAgentId,
      toolId: string,
      opts?: { silent?: boolean; skipWrite?: boolean }
    ): number => {
      if (fromAgentId === toAgentId) return 0;
      const silent = opts?.silent ?? false;
      const toolLabel = getToolBrandMeta(toolId).name;
      if (getAgentToolEnabledModelIds(fromAgentId, toolId).length === 0) {
        if (!silent) {
          const fromName =
            rawBindings.find((b) => b.agentId === fromAgentId)?.name ?? fromAgentId;
          notify(t("pool.toast.noModelsForTool", { name: fromName, tool: toolLabel }), "info");
        }
        return 0;
      }
      const plan = resolveAgentToolModelPlan(fromAgentId, toAgentId, toolId);
      if (!plan) {
        if (!silent) notify(t("pool.toast.sourceModelsGone"), "info");
        return 0;
      }

      setAgentToolModels(toAgentId, toolId, plan.models, {
        preferredDefaultModelId: plan.defaultModelId,
        silent: true,
        skipWrite: opts?.skipWrite,
      });

      if (!silent) {
        const fromName =
          rawBindings.find((b) => b.agentId === fromAgentId)?.name ?? fromAgentId;
        const toName =
          rawBindings.find((b) => b.agentId === toAgentId)?.name ?? toAgentId;
        notify(
          t("pool.toast.planCopied", { from: fromName, tool: toolLabel, to: toName, models: plan.models.length }),
          "success"
        );
      }
      return plan.models.length;
    },
    [
      getAgentToolEnabledModelIds,
      notify,
      rawBindings,
      resolveAgentToolModelPlan,
      setAgentToolModels,
    ]
  );

  /** 把某个订阅方案渲染成一条 batch 命令条目（无内容返回 null）。 */
  const buildBatchEntry = useCallback(
    (fromAgentId: TargetAgentId, toAgentId: TargetAgentId, toolId: string) => {
      const plan = resolveAgentToolModelPlan(fromAgentId, toAgentId, toolId);
      if (!plan) return null;
      // 先只更新前端状态，写入统一由 batch 命令提交
      setAgentToolModels(toAgentId, toolId, plan.models, {
        preferredDefaultModelId: plan.defaultModelId,
        silent: true,
        skipWrite: true,
      });
      const targetPoolId =
        rawBindingsRef.current.find((b) => b.agentId === toAgentId)?.mountedPoolIds[0] ??
        DEFAULT_PLAN_ID;
      return {
        toolId,
        modelIds: plan.models,
        defaultModelKey: plan.defaultModelId
          ? makeDefaultModelKey(
              targetPoolId,
              formatScopedModelId(toolId, plan.defaultModelId)
            )
          : undefined,
      };
    },
    [resolveAgentToolModelPlan, setAgentToolModels]
  );

  /** 用一个批量命令提交某 Agent 的多组订阅方案（避免 N 条命令各重建一次 workspace）。 */
  const commitModelPlanBatch = useCallback(
    async (
      toAgentId: TargetAgentId,
      entries: Array<{ toolId: string; modelIds: string[]; defaultModelKey?: string }>
    ) => {
      if (entries.length === 0) return;
      cancelPendingModelWrites(toAgentId);
      await syncWorkspaceCommand("set_agent_tool_models_batch_cmd", {
        agentId: toAgentId,
        entries,
      });
    },
    [cancelPendingModelWrites, syncWorkspaceCommand]
  );

  /** 把当前 Agent 的模型方案同步到其余已安装 Agent（仅当前订阅工具）。 */
  const syncAgentToolModelPlanToAllAgents = useCallback(
    (sourceAgentId: TargetAgentId, toolId: string): number => {
      const toolLabel = getToolBrandMeta(toolId).name;
      const pendingBatches: Array<{
        targetAgentId: TargetAgentId;
        entries: Array<{ toolId: string; modelIds: string[]; defaultModelKey?: string }>;
      }> = [];
      for (const binding of agentBindings) {
        if (!binding.installed || binding.agentId === sourceAgentId) continue;
        const entry = buildBatchEntry(sourceAgentId, binding.agentId, toolId);
        if (!entry) continue;
        pendingBatches.push({ targetAgentId: binding.agentId, entries: [entry] });
      }
      if (pendingBatches.length > 0) {
        void (async () => {
          for (const batch of pendingBatches) {
            await commitModelPlanBatch(batch.targetAgentId, batch.entries);
          }
        })();
        notify(
          t("pool.toast.modelPlanSynced", { tool: toolLabel, count: pendingBatches.length }),
          "success"
        );
      } else {
        notify(t("pool.toast.noModelPlan", { tool: toolLabel }), "info");
      }
      return pendingBatches.length;
    },
    [agentBindings, buildBatchEntry, commitModelPlanBatch, notify]
  );

  /**
   * 把一个 Agent 在**所有订阅工具**上的模型方案复制给另一个 Agent。
   *
   * 逐个订阅手动点「复制方案」在 4~5 个工具下非常啰嗦，这里一次遍历完成。
   */
  const copyAgentAllToolModelPlans = useCallback(
    (fromAgentId: TargetAgentId, toAgentId: TargetAgentId): number => {
      if (fromAgentId === toAgentId) return 0;
      const toolIds = getAgentConfiguredToolIds(fromAgentId);
      const entries: Array<{
        toolId: string;
        modelIds: string[];
        defaultModelKey?: string;
      }> = [];
      for (const toolId of toolIds) {
        const entry = buildBatchEntry(fromAgentId, toAgentId, toolId);
        if (entry) entries.push(entry);
      }
      if (entries.length === 0) {
        notify(t("pool.toast.sourceNoPlans"), "info");
        return 0;
      }
      void commitModelPlanBatch(toAgentId, entries);
      const fromName =
        rawBindings.find((b) => b.agentId === fromAgentId)?.name ?? fromAgentId;
      const toName = rawBindings.find((b) => b.agentId === toAgentId)?.name ?? toAgentId;
      notify(
        t("pool.toast.plansCopied", { from: fromName, count: entries.length, to: toName }),
        "success"
      );
      return entries.length;
    },
    [buildBatchEntry, commitModelPlanBatch, getAgentConfiguredToolIds, notify, rawBindings]
  );

  /** 把当前 Agent 在**所有订阅工具**上的模型方案同步到其余已安装 Agent。 */
  const syncAllToolModelPlansToAllAgents = useCallback(
    (sourceAgentId: TargetAgentId): number => {
      const toolIds = getAgentConfiguredToolIds(sourceAgentId);
      if (toolIds.length === 0) {
        notify(t("pool.toast.noPlansCurrent"), "info");
        return 0;
      }
      const pendingBatches: Array<{
        targetAgentId: TargetAgentId;
        entries: Array<{ toolId: string; modelIds: string[]; defaultModelKey?: string }>;
      }> = [];
      let syncedGroups = 0;
      for (const binding of agentBindings) {
        if (!binding.installed || binding.agentId === sourceAgentId) continue;
        const entries: Array<{
          toolId: string;
          modelIds: string[];
          defaultModelKey?: string;
        }> = [];
        for (const toolId of toolIds) {
          const entry = buildBatchEntry(sourceAgentId, binding.agentId, toolId);
          if (entry) entries.push(entry);
        }
        if (entries.length === 0) continue;
        pendingBatches.push({ targetAgentId: binding.agentId, entries });
        syncedGroups += entries.length;
      }
      if (pendingBatches.length > 0) {
        void (async () => {
          for (const batch of pendingBatches) {
            await commitModelPlanBatch(batch.targetAgentId, batch.entries);
          }
        })();
        notify(
          t("pool.toast.plansSynced", {
            tools: toolIds.length,
            agents: pendingBatches.length,
            groups: syncedGroups,
          }),
          "success"
        );
      }
      return pendingBatches.length;
    },
    [
      agentBindings,
      buildBatchEntry,
      commitModelPlanBatch,
      getAgentConfiguredToolIds,
      notify,
    ]
  );

  const materializePoolCandidates = useCallback(
    (pool: AccountPool): AccountPool => {
      const existingAccIds = new Set(pool.members.map((m) => m.accountId));
      const missingCandidates = candidates.filter((c) => !existingAccIds.has(c.accountId));
      if (missingCandidates.length === 0) return pool;
      let nextPrio = pool.members.reduce((max, m) => Math.max(max, m.priority), 0) + 1;
      const appended: PoolMember[] = missingCandidates.map((cand) => ({
        id: `pm-${pool.id}-${cand.accountId}`,
        accountId: cand.accountId,
        toolId: cand.toolId,
        label: cand.label,
        uidMasked: cand.uidMasked,
        supportedModels: [],
        tier: cand.toolId === "custom_api_key" ? "t3_fallback" : "t1_primary",
        channel: cand.channel,
        enabled: true,
        priority: nextPrio++,
        quotaPercent: cand.quotaPercent,
        quotaText: cand.quotaText,
        quotaTextKey: cand.quotaTextKey,
        quotaTextParams: cand.quotaTextParams,
        isActiveOnClient: cand.isActiveOnClient,
        accountStatus: cand.accountStatus,
        codeArtsMode: cand.codeArtsMode,
        lastLatencyMs: 540,
      }));
      return {
        ...pool,
        members: [...pool.members, ...appended],
      };
    },
    [candidates]
  );

  const getPlanToolEnabledModelIds = useCallback(
    (poolId: string, toolId: string): string[] => {
      const pool = poolsRef.current.find((p) => p.id === poolId);
      if (!pool) return [];
      const enabledPolicyIds = new Set(
        pool.modelPolicies.filter((mp) => mp.enabled).map((mp) => mp.modelId)
      );
      const enabled = new Set<string>();
      const toolMembers = pool.members.filter((m) => m.toolId === toolId);
      for (const m of toolMembers) {
        for (const rawMid of m.supportedModels) {
          const { toolId: scopedTid, modelId: bare } = splitScopedModelId(rawMid);
          if (scopedTid && scopedTid !== toolId) continue;
          if (
            enabledPolicyIds.has(rawMid) ||
            enabledPolicyIds.has(formatScopedModelId(toolId, bare)) ||
            (!scopedTid && enabledPolicyIds.has(bare))
          ) {
            enabled.add(bare);
          }
        }
      }
      return Array.from(enabled);
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [pools]
  );

  const getPlanToolAccounts = useCallback(
    (poolId: string, toolId: string): PoolMember[] => {
      const sourcePool = pools.find((p) => p.id === poolId);
      const result: PoolMember[] = [];
      const seenAccIds = new Set<string>();
      if (sourcePool) {
        const sortedMembers = [...sourcePool.members]
          .filter((m) => m.toolId === toolId)
          .sort((a, b) => a.priority - b.priority);
        for (const m of sortedMembers) {
          if (seenAccIds.has(m.accountId)) continue;
          seenAccIds.add(m.accountId);
          result.push(m);
        }
      }
      let nextPrio = result.reduce((max, m) => Math.max(max, m.priority), 0) + 1;
      for (const cand of candidates) {
        if (cand.toolId !== toolId || seenAccIds.has(cand.accountId)) continue;
        seenAccIds.add(cand.accountId);
        result.push({
          id: `cand-${poolId}-${cand.accountId}`,
          accountId: cand.accountId,
          toolId: cand.toolId,
          label: cand.label,
          uidMasked: cand.uidMasked,
          supportedModels: candidateScopedModels(cand),
          tier: cand.toolId === "custom_api_key" ? "t3_fallback" : "t1_primary",
          channel: cand.channel,
          enabled: true,
          priority: nextPrio++,
          quotaPercent: cand.quotaPercent,
          quotaText: cand.quotaText,
          quotaTextKey: cand.quotaTextKey,
          quotaTextParams: cand.quotaTextParams,
          isActiveOnClient: cand.isActiveOnClient,
          accountStatus: cand.accountStatus,
          codeArtsMode: cand.codeArtsMode,
          lastLatencyMs: 540,
        });
      }
      return result;
    },
    [candidates, pools]
  );

  const getPlanConfiguredToolIds = useCallback(
    (poolId: string): string[] => {
      const pool = poolsRef.current.find((p) => p.id === poolId);
      if (!pool) return [];
      const seen = new Set<string>();
      const toolIds: string[] = [];
      for (const m of pool.members) {
        if (seen.has(m.toolId)) continue;
        seen.add(m.toolId);
        if (getPlanToolEnabledModelIds(poolId, m.toolId).length > 0) {
          toolIds.push(m.toolId);
        }
      }
      return toolIds;
    },
    [getPlanToolEnabledModelIds]
  );

  const setPlanToolModels = useCallback(
    (
      poolId: string,
      toolId: string,
      modelIds: string[],
      opts?: { silent?: boolean; enableListed?: boolean }
    ) => {
      const targetPool = poolsRef.current.find((p) => p.id === poolId);
      if (!targetPool) return;
      const enableListed = opts?.enableListed ?? true;
      const uniqueBare = Array.from(
        new Set(modelIds.map((m) => splitScopedModelId(m).modelId).filter(Boolean))
      );
      const scopedList = uniqueBare.map((bare) => formatScopedModelId(toolId, bare));

      const updatedPools = poolsRef.current.map((p) => {
        if (p.id !== poolId) return p;
        const materialized = materializePoolCandidates(p);
        return applyToolModelPlanToPool(materialized, toolId, scopedList, enableListed);
      });

      const updatedBindings: AgentBinding[] = rawBindingsRef.current.map((b) => {
        if (!b.mountedPoolIds.includes(poolId)) return b;
        const validDefault = resolveValidDefaultModelKey(
          b.agentId,
          b.mountedPoolIds,
          b.defaultModelKey,
          updatedPools
        );
        const exposed = computeAgentExposedModels(
          { ...b, defaultModelKey: validDefault },
          updatedPools
        );
        const needsRestart = b.running && b.requiresRestartOnGatewayChange === true;
        const nextStatus =
          exposed.length === 0 ? "unbound" : resolveBindingStatusAfterModelChange(b);
        return {
          ...b,
          defaultModelKey: validDefault,
          status: nextStatus,
          driftReason: undefined,
          restartHint: !needsRestart
            ? undefined
            : b.agentId === "claude_desktop"
              ? t("pool.hint.claudeCatalogRestart")
              : b.agentId === "codex_desktop"
                ? t("pool.hint.codexCatalogModels")
                : undefined,
          options: {
            ...b.options,
            dshDualCredsWritten:
              b.agentId === "dsh" ? true : b.options.dshDualCredsWritten,
          },
        };
      });

      poolsRef.current = updatedPools;
      rawBindingsRef.current = updatedBindings;
      setPools(updatedPools);
      setRawBindings(updatedBindings);

      const toolLabel = getToolBrandMeta(toolId).name;
      queueModelWrite({
        kind: "plan",
        poolId,
        toolId,
        modelIds: uniqueBare,
        defaultModelKey: null,
        message:
          scopedList.length === 0
            ? t("pool.toast.modelsCleared", { tool: toolLabel })
            : t("pool.toast.modelsOpened", { tool: toolLabel, count: scopedList.length }),
        silent: opts?.silent,
        enableListed,
      });
    },
    [materializePoolCandidates, queueModelWrite]
  );

  const selectAllPlanToolModels = useCallback(
    (poolId: string, toolId: string, filterModelIds?: string[]) => {
      const options = getCatalogModelsForTool(toolId, candidates);
      const targetIds = filterModelIds ? filterModelIds : options.map((o) => o.id);
      const current = getPlanToolEnabledModelIds(poolId, toolId);
      const merged = filterModelIds
        ? Array.from(new Set([...current, ...targetIds]))
        : targetIds;
      setPlanToolModels(poolId, toolId, merged);
    },
    [candidates, getPlanToolEnabledModelIds, setPlanToolModels]
  );

  const selectLowRatePlanToolModels = useCallback(
    (poolId: string, toolId: string) => {
      const options = getCatalogModelsForTool(toolId, candidates);
      const lowRateIds = options
        .filter(
          (o) =>
            !splitModelTierId(o.id).tierKey &&
            (o.isFree ||
              (typeof o.creditMultiplier === "number" && o.creditMultiplier <= 0.25) ||
              /flash|turbo|mini|fast/i.test(o.id))
        )
        .map((o) => o.id);
      if (lowRateIds.length === 0) {
        notify(t("pool.toast.lowRateKept"), "info");
        setPlanToolModels(
          poolId,
          toolId,
          options.slice(0, 2).map((o) => o.id)
        );
        return;
      }
      setPlanToolModels(poolId, toolId, lowRateIds);
    },
    [candidates, notify, setPlanToolModels]
  );

  const invertPlanToolModels = useCallback(
    (poolId: string, toolId: string, filterModelIds?: string[]) => {
      const options = getCatalogModelsForTool(toolId, candidates);
      const scopeIds = filterModelIds ?? options.map((o) => o.id);
      const scopeSet = new Set(scopeIds);
      const current = new Set(getPlanToolEnabledModelIds(poolId, toolId));
      const next = new Set<string>();
      for (const id of current) {
        if (!scopeSet.has(id)) next.add(id);
      }
      for (const id of scopeIds) {
        if (!current.has(id)) next.add(id);
      }
      setPlanToolModels(poolId, toolId, Array.from(next));
    },
    [candidates, getPlanToolEnabledModelIds, setPlanToolModels]
  );

  const clearPlanToolModels = useCallback(
    (poolId: string, toolId: string) => {
      setPlanToolModels(poolId, toolId, []);
    },
    [setPlanToolModels]
  );

  const clearPlanConfig = useCallback(
    (poolId: string, scope: "models" | "all") => {
      const targetPool = poolsRef.current.find((p) => p.id === poolId);
      if (!targetPool) return;

      // 取消该方案在 250ms 防抖队列中尚未提交的模型写入，防止旧写入回放覆盖清空结果
      const keyPrefix = `plan:${poolId}:`;
      for (const key of Array.from(pendingModelWritesRef.current.keys())) {
        if (key.startsWith(keyPrefix)) {
          pendingModelWritesRef.current.delete(key);
          modelWriteGenRef.current.set(key, (modelWriteGenRef.current.get(key) ?? 0) + 1);
        }
      }
      if (pendingModelWritesRef.current.size === 0 && modelWriteTimerRef.current !== null) {
        window.clearTimeout(modelWriteTimerRef.current);
        modelWriteTimerRef.current = null;
      }

      const updatedPools: AccountPool[] = poolsRef.current.map((p) => {
        if (p.id !== poolId) return p;
        const nextMembers = p.members.map((m) => ({
          ...m,
          supportedModels: [],
          ...(scope === "all" ? { enabled: true } : {}),
        }));
        if (scope === "all") {
          nextMembers.sort((a, b) => a.accountId.localeCompare(b.accountId));
          nextMembers.forEach((m, idx) => {
            m.priority = idx + 1;
          });
        }
        return {
          ...p,
          members: nextMembers,
          modelPolicies: [],
          ...(scope === "all"
            ? {
                strategy: "order" as const,
                skipActiveClientAccount: true,
                cooldownSeconds: 60,
              }
            : {}),
        };
      });

      const updatedBindings: AgentBinding[] = rawBindingsRef.current.map((b) => {
        if (!b.mountedPoolIds.includes(poolId)) return b;
        const validDefault = resolveValidDefaultModelKey(
          b.agentId,
          b.mountedPoolIds,
          b.defaultModelKey,
          updatedPools
        );
        const exposed = computeAgentExposedModels(
          { ...b, defaultModelKey: validDefault },
          updatedPools
        );
        const nextStatus =
          exposed.length === 0 ? "unbound" : resolveBindingStatusAfterModelChange(b);
        return {
          ...b,
          defaultModelKey: exposed.length === 0 ? null : validDefault,
          status: nextStatus,
          driftReason: undefined,
          restartHint: undefined,
        };
      });

      poolsRef.current = updatedPools;
      rawBindingsRef.current = updatedBindings;
      setPools(updatedPools);
      setRawBindings(updatedBindings);

      const planName = targetPool.name;
      notify(
        scope === "all"
          ? t("agents.plan.toastClearedAllConfig", { plan: planName })
          : t("agents.plan.toastClearedAllModels", { plan: planName }),
        "success"
      );

      void syncWorkspaceCommand("clear_plan_config_cmd", { poolId, scope });
    },
    [notify, syncWorkspaceCommand]
  );

  const commitPlanToolAccountSchedule = useCallback(
    (
      poolId: string,
      toolId: string,
      transformToolMembers: (toolMembers: PoolMember[]) => PoolMember[],
      patch?: {
        strategy?: AccountPool["strategy"];
        skipActiveClientAccount?: boolean;
        cooldownSeconds?: number;
      },
      toastMsg?: string
    ) => {
      const targetPool = poolsRef.current.find((p) => p.id === poolId);
      if (!targetPool) return;

      let orderedAccIds: string[] = [];
      let enabledAccIds: string[] = [];

      const updatedPools = poolsRef.current.map((p) => {
        if (p.id !== poolId) return p;
        const materialized = materializePoolCandidates(p);
        const currentToolMembers = materialized.members
          .filter((m) => m.toolId === toolId)
          .sort((a, b) => a.priority - b.priority);
        const nextToolMembers = transformToolMembers(currentToolMembers);
        orderedAccIds = nextToolMembers.map((m) => m.accountId);
        enabledAccIds = nextToolMembers.filter((m) => m.enabled).map((m) => m.accountId);

        const toolPrioritySlots = currentToolMembers
          .map((m) => m.priority)
          .sort((a, b) => a - b);
        const updatedByAcc = new Map<string, PoolMember>();
        nextToolMembers.forEach((m, idx) => {
          updatedByAcc.set(m.accountId, {
            ...m,
            priority: toolPrioritySlots[idx] ?? materialized.members.length + idx + 1,
          });
        });

        const nextMembers = materialized.members
          .map((m) => (m.toolId === toolId ? (updatedByAcc.get(m.accountId) ?? m) : m))
          .sort((a, b) => a.priority - b.priority);

        return {
          ...materialized,
          ...(patch?.strategy !== undefined ? { strategy: patch.strategy } : {}),
          ...(patch?.skipActiveClientAccount !== undefined
            ? { skipActiveClientAccount: patch.skipActiveClientAccount }
            : {}),
          ...(patch?.cooldownSeconds !== undefined
            ? { cooldownSeconds: patch.cooldownSeconds }
            : {}),
          members: nextMembers,
        };
      });

      poolsRef.current = updatedPools;
      setPools(updatedPools);
      if (toastMsg) {
        notify(toastMsg, "success");
      }

      void (async () => {
        await flushModelWrites();
        await syncWorkspaceCommand("update_plan_tool_schedule_cmd", {
          poolId,
          toolId,
          orderedAccountIds: orderedAccIds,
          enabledAccountIds: enabledAccIds,
          strategy: patch?.strategy ?? null,
          skipActiveClientAccount: patch?.skipActiveClientAccount ?? null,
          cooldownSeconds: patch?.cooldownSeconds ?? null,
        });
      })();
    },
    [flushModelWrites, materializePoolCandidates, notify, syncWorkspaceCommand]
  );

  const promotePlanToolPrimaryAccount = useCallback(
    (poolId: string, toolId: string, accountId: string) => {
      commitPlanToolAccountSchedule(
        poolId,
        toolId,
        (list) => {
          const target = list.find((m) => m.accountId === accountId);
          if (!target) return list;
          const rest = list.filter((m) => m.accountId !== accountId);
          return [{ ...target, enabled: true }, ...rest];
        },
        undefined,
        t("pool.toast.primarySwitched")
      );
    },
    [commitPlanToolAccountSchedule]
  );

  const reorderPlanToolAccount = useCallback(
    (poolId: string, toolId: string, accountId: string, direction: "up" | "down") => {
      commitPlanToolAccountSchedule(poolId, toolId, (list) => {
        const idx = list.findIndex((m) => m.accountId === accountId);
        if (idx < 0) return list;
        const swapIdx = direction === "up" ? idx - 1 : idx + 1;
        if (swapIdx < 0 || swapIdx >= list.length) return list;
        const next = [...list];
        [next[idx], next[swapIdx]] = [next[swapIdx], next[idx]];
        return next;
      });
    },
    [commitPlanToolAccountSchedule]
  );

  const togglePlanToolAccountEnabled = useCallback(
    (poolId: string, toolId: string, accountId: string) => {
      commitPlanToolAccountSchedule(poolId, toolId, (list) =>
        list.map((m) => (m.accountId === accountId ? { ...m, enabled: !m.enabled } : m))
      );
    },
    [commitPlanToolAccountSchedule]
  );

  const setAllPlanToolAccountsEnabled = useCallback(
    (poolId: string, toolId: string, mode: "all" | "primary_only") => {
      commitPlanToolAccountSchedule(
        poolId,
        toolId,
        (list) =>
          list.map((m, idx) => ({
            ...m,
            enabled: mode === "all" ? true : idx === 0,
          })),
        undefined,
        mode === "all" ? t("pool.toast.allAccountsEnabled") : t("pool.toast.primaryOnly")
      );
    },
    [commitPlanToolAccountSchedule]
  );

  const sortPlanToolAccountsByQuota = useCallback(
    (poolId: string, toolId: string) => {
      commitPlanToolAccountSchedule(
        poolId,
        toolId,
        (list) =>
          [...list].sort((a, b) => {
            const qa = a.quotaPercent ?? -1;
            const qb = b.quotaPercent ?? -1;
            if (qb !== qa) return qb - qa;
            return a.priority - b.priority;
          }),
        undefined,
        t("pool.toast.reorderedByQuota")
      );
    },
    [commitPlanToolAccountSchedule]
  );

  const updatePlanToolRoutingOptions = useCallback(
    (
      poolId: string,
      toolId: string,
      patch: {
        strategy?: AccountPool["strategy"];
        skipActiveClientAccount?: boolean;
        cooldownSeconds?: number;
      }
    ) => {
      commitPlanToolAccountSchedule(
        poolId,
        toolId,
        (list) => list,
        patch
      );
    },
    [commitPlanToolAccountSchedule]
  );

  const value = useMemo<PoolPrototypeContextValue>(
    () => ({
      isTauriRuntime,
      gateway,
      pools,
      selectedPoolId,
      setSelectedPoolId,
      candidates,
      isWorkspaceReady,
      agentBindings,
      traces,
      isRefreshingModels,
      refreshWorkspace,
      refreshUpstreamModels,
      ensureUpstreamModels,
      toggleGateway,
      gatewayBusy,
      updateGatewayPort,
      checkGatewayPort,
      restartRunningDesktopAgents,
      cycleBridgeRuntime,
      toggleProxySimulation,
      createPool,
      updatePool,
      deletePool,
      togglePoolEnabled,
      reorderPoolMember,
      togglePoolMember,
      togglePoolMemberModel,
      updatePoolMemberTier,
      togglePoolModelEnabled,
      setPoolModelFallback,
      setPoolModelThinking,
      addMembersToPool,
      removePoolMember,
      injectMemberCooldown,
      clearMemberCooldown,
      authorizeCodeArtsIsolated,
      applyAccountPresetModels,
      updateAgentMountedPools,
      setAgentDefaultModel,
      mountPoolToAgents,
      unmountPoolFromAgent,
      unbindAgent,
      clearAgentWiring,
      clearAllAgentWiring,
      repairAgentDrift,
      restartAgentClient,
      restartingAgentId,
      toggleAgentOption,
      detectAgentEnvironment,
      detectingAgents,
      refreshAgentRunning,
      runPoolSimulation,
      getAgentToolModelOptions,
      getAgentToolEnabledModelIds,
      getAgentToolAccounts,
      getAgentPrimaryPool,
      setAgentToolModels,
      selectAllAgentToolModels,
      selectLowRateAgentToolModels,
      invertAgentToolModels,
      clearAgentToolModels,
      setAgentDefaultToolModel,
      promoteAgentToolPrimaryAccount,
      reorderAgentToolAccount,
      toggleAgentToolAccountEnabled,
      setAllAgentToolAccountsEnabled,
      sortAgentToolAccountsByQuota,
      updateAgentToolRoutingOptions,
      syncToolScheduleToAllAgents,
      getAgentScheduledToolIds,
      syncAllToolSchedulesToAllAgents,
      copyAgentAllToolSchedules,
      copyAgentToolModelPlan,
      syncAgentToolModelPlanToAllAgents,
      getAgentConfiguredToolIds,
      copyAgentAllToolModelPlans,
      syncAllToolModelPlansToAllAgents,
      createRoutingPlan,
      renameRoutingPlan,
      bindAgentToPlan,
      getPlanBoundAgents,
      getPlanToolEnabledModelIds,
      getPlanToolAccounts,
      getPlanConfiguredToolIds,
      setPlanToolModels,
      selectAllPlanToolModels,
      selectLowRatePlanToolModels,
      invertPlanToolModels,
      clearPlanToolModels,
      clearPlanConfig,
      promotePlanToolPrimaryAccount,
      reorderPlanToolAccount,
      togglePlanToolAccountEnabled,
      setAllPlanToolAccountsEnabled,
      sortPlanToolAccountsByQuota,
      updatePlanToolRoutingOptions,
    }),
    [
      isTauriRuntime,
      gateway,
      pools,
      selectedPoolId,
      candidates,
      isWorkspaceReady,
      agentBindings,
      traces,
      isRefreshingModels,
      refreshWorkspace,
      refreshUpstreamModels,
      ensureUpstreamModels,
      toggleGateway,
      gatewayBusy,
      updateGatewayPort,
      checkGatewayPort,
      restartRunningDesktopAgents,
      cycleBridgeRuntime,
      toggleProxySimulation,
      createPool,
      updatePool,
      deletePool,
      togglePoolEnabled,
      reorderPoolMember,
      togglePoolMember,
      togglePoolMemberModel,
      updatePoolMemberTier,
      togglePoolModelEnabled,
      setPoolModelFallback,
      setPoolModelThinking,
      addMembersToPool,
      removePoolMember,
      injectMemberCooldown,
      clearMemberCooldown,
      authorizeCodeArtsIsolated,
      applyAccountPresetModels,
      updateAgentMountedPools,
      setAgentDefaultModel,
      mountPoolToAgents,
      unmountPoolFromAgent,
      unbindAgent,
      clearAgentWiring,
      clearAllAgentWiring,
      repairAgentDrift,
      restartAgentClient,
      restartingAgentId,
      toggleAgentOption,
      detectAgentEnvironment,
      detectingAgents,
      refreshAgentRunning,
      runPoolSimulation,
      getAgentToolModelOptions,
      getAgentToolEnabledModelIds,
      getAgentToolAccounts,
      getAgentPrimaryPool,
      setAgentToolModels,
      selectAllAgentToolModels,
      selectLowRateAgentToolModels,
      invertAgentToolModels,
      clearAgentToolModels,
      setAgentDefaultToolModel,
      promoteAgentToolPrimaryAccount,
      reorderAgentToolAccount,
      toggleAgentToolAccountEnabled,
      setAllAgentToolAccountsEnabled,
      sortAgentToolAccountsByQuota,
      updateAgentToolRoutingOptions,
      syncToolScheduleToAllAgents,
      getAgentScheduledToolIds,
      syncAllToolSchedulesToAllAgents,
      copyAgentAllToolSchedules,
      copyAgentToolModelPlan,
      syncAgentToolModelPlanToAllAgents,
      getAgentConfiguredToolIds,
      copyAgentAllToolModelPlans,
      syncAllToolModelPlansToAllAgents,
      createRoutingPlan,
      renameRoutingPlan,
      bindAgentToPlan,
      getPlanBoundAgents,
      getPlanToolEnabledModelIds,
      getPlanToolAccounts,
      getPlanConfiguredToolIds,
      setPlanToolModels,
      selectAllPlanToolModels,
      selectLowRatePlanToolModels,
      invertPlanToolModels,
      clearPlanToolModels,
      clearPlanConfig,
      promotePlanToolPrimaryAccount,
      reorderPlanToolAccount,
      togglePlanToolAccountEnabled,
      setAllPlanToolAccountsEnabled,
      sortPlanToolAccountsByQuota,
      updatePlanToolRoutingOptions,
    ]
  );

  return (
    <PoolPrototypeContext.Provider value={value}>
      <CooldownClockContext.Provider value={nowMs}>
        {children}
      </CooldownClockContext.Provider>
    </PoolPrototypeContext.Provider>
  );
}

export function usePoolPrototype(): PoolPrototypeContextValue {
  const ctx = useContext(PoolPrototypeContext);
  return ctx ?? DEFAULT_FALLBACK_VALUE;
}
