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
import { getToolBrandMeta, syncExposedVendorNames } from "../domain/toolRegistry";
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
  INITIAL_POOLS,
  INITIAL_ROUTING_TRACES,
} from "../data/mockPoolData";
import {
  INITIAL_GATEWAY_STATE,
  UPSTREAM_MODEL_OPTIONS,
  buildAgentConfigSnippets,
  computeAgentExposedModels,
  createInitialAgentBindings,
  formatScopedModelId,
  getCatalogModelsForTool,
  resolveMemberTierShortLabel,
  splitScopedModelId,
  syncPoolModelPolicies,
  type CatalogModelEntry,
} from "../domain/poolDomain";

import {
  applyToolModelPlanToPool,
  reapplyPendingModelWrites,
  resolveBindingStatusAfterModelChange,
  type PendingModelWrite,
} from "./usePoolPrototypeStore.modelPlan";

export {
  applyToolModelPlanToPool,
  reapplyPendingModelWrites,
  resolveBindingStatusAfterModelChange,
};
export type { PendingModelWrite };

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
  candidates: UpstreamAccountCandidate[];
  /** 号池工作区是否已经结束首次读取（读取失败也会置 true，用于解除骨架态） */
  isWorkspaceReady: boolean;
  /** 是否成功取到过至少一份工作区快照：区分「读取失败导致的空」与「真实的空」 */
  hasWorkspaceSnapshot: boolean;
  agentBindings: AgentBinding[];
  traces: RoutingTraceItem[];
  isRefreshingModels: boolean;
  refreshWorkspace: () => Promise<boolean>;
  refreshUpstreamModels: (opts?: { accountId?: string; toolId?: string }) => Promise<void>;
  /** TTL 感知的自动探测：只探测缓存已过期/缺失的账号，静默失败 */
  ensureUpstreamModels: (
    opts?: string | { accountId?: string; toolId?: string }
  ) => Promise<void>;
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
  restartingAgentId: TargetAgentId | null;
  toggleAgentOption: (agentId: TargetAgentId, key: keyof AgentBindingOptions) => void;
  detectAgentEnvironment: () => Promise<void>;
  detectingAgents: boolean;
  refreshAgentRunning: () => void;
  runPoolSimulation: (input: RunPoolSimulationInput) => Promise<RunPoolSimulationResult>;
  getAgentToolModelOptions: (toolId: string) => CatalogModelEntry[];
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
  /** toolId → 后端 `tool_display_name`；暴露模型的厂商名以它为准，缺失时回退品牌元数据。 */
  toolDisplayNames?: Record<string, string>;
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
  /** 匹配到但没有可用凭据、无法探测的账号数 */
  noCredentialCount: number;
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
/**
 * 统计探测范围内候选账号的模型目录去重总数。
 *
 * 探测结果里的 live/client/cache/catalog 计数都是**账号数**（每条 item 对应一个账号），
 * 模型数要另算：取范围内各候选账号的 modelOptions（或 defaultModels）按「工具 + 模型」
 * 去重，避免「读到 3 个」被误解成只读到 3 个模型。
 */
function countDistinctModelsInScope(
  workspace: PoolWorkspaceState,
  opts?: { accountId?: string; toolId?: string }
): number {
  const ids = new Set<string>();
  for (const c of workspace.candidates ?? []) {
    if (opts?.accountId && c.accountId !== opts.accountId) continue;
    if (opts?.toolId && c.toolId !== opts.toolId) continue;
    const options = c.modelOptions ?? [];
    if (options.length > 0) {
      for (const m of options) ids.add(`${c.toolId}:${m.id}`);
    } else {
      for (const m of c.defaultModels ?? []) ids.add(`${c.toolId}:${m}`);
    }
  }
  return ids.size;
}

function describeProbeResult(
  result: RefreshUpstreamModelsResult,
  opts?: { accountId?: string; toolId?: string }
): string {
  const scope = opts?.accountId
    ? t("pool.probe.scopeAccount")
    : opts?.toolId
      ? t("pool.probe.scopeTool")
      : t("pool.probe.scopeAll");
  const { probedCount, failedCount, items } = result;
  if (probedCount === 0) {
    // 区分「确实有账号但缺少凭据」与「筛选条件下没有可探测的账号」，
    // 否则传错筛选参数或该工具下没有账号时也会误报成「缺少凭据」。
    if (result.noCredentialCount > 0) {
      return t("pool.probe.noCredentials", { scope });
    }
    return t("pool.probe.noTargets", { scope });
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
  // 全部探测都失败时，工作区里剩下的只是静态兜底目录；此时报「共 N 个模型」
  // 会被误解成探测成功，只在至少有一类结果命中时才展示模型总数。
  const hasAnySuccess =
    liveCount > 0 || clientCount > 0 || cacheCount > 0 || catalogCount > 0;
  const modelTotal = hasAnySuccess ? countDistinctModelsInScope(result.workspace, opts) : 0;
  if (modelTotal > 0) parts.push(t("pool.probe.modelTotal", { count: modelTotal }));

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
}const FALLBACK_EMPTY_TRACE: RoutingTraceItem = {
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
  candidates: [],
  isWorkspaceReady: false,
  hasWorkspaceSnapshot: false,
  agentBindings: [],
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
  toggleProxySimulation: () => {},
  deletePool: () => {},
  applyAccountPresetModels: async () => {},
  applyToolPresetModels: async () => {},
  updateAgentMountedPools: () => {},
  setAgentDefaultModel: () => {},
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
const CooldownBoundaryContext = createContext<number>(Date.now());

export function useCooldownNowMs(): number {
  return useContext(CooldownClockContext);
}

/** 只在冷却到期边界刷新（而非每秒跳动），供无需逐秒倒计时的视图订阅。 */
export function useCooldownBoundaryMs(): number {
  return useContext(CooldownBoundaryContext);
}

function CooldownClockProvider({
  pools,
  children,
}: {
  pools: AccountPool[];
  children: React.ReactNode;
}) {
  const [nowMs, setNowMs] = useState<number>(() => Date.now());
  const [boundaryMs, setBoundaryMs] = useState<number>(() => Date.now());

  const nextExpiryMs = useMemo(() => {
    let earliest: number | null = null;
    for (const p of pools) {
      for (const m of p.members) {
        if (typeof m.cooldownUntilMs === "number" && m.cooldownUntilMs > boundaryMs) {
          if (earliest === null || m.cooldownUntilMs < earliest) {
            earliest = m.cooldownUntilMs;
          }
        }
      }
    }
    return earliest;
  }, [pools, boundaryMs]);

  useEffect(() => {
    if (nextExpiryMs === null) return;
    let timer: number | null = null;
    const schedule = () => {
      if (timer !== null) {
        window.clearTimeout(timer);
        timer = null;
      }
      const delay = Math.max(50, nextExpiryMs - Date.now() + 50);
      timer = window.setTimeout(() => {
        setBoundaryMs(Date.now());
      }, delay);
    };
    const syncVisibility = () => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden") {
        if (timer !== null) {
          window.clearTimeout(timer);
          timer = null;
        }
      } else if (Date.now() >= nextExpiryMs) {
        setBoundaryMs(Date.now());
      } else {
        schedule();
      }
    };
    syncVisibility();
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", syncVisibility);
    }
    return () => {
      if (timer !== null) {
        window.clearTimeout(timer);
      }
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", syncVisibility);
      }
    };
  }, [nextExpiryMs]);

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

  return (
    <CooldownBoundaryContext.Provider value={boundaryMs}>
      <CooldownClockContext.Provider value={nowMs}>
        {children}
      </CooldownClockContext.Provider>
    </CooldownBoundaryContext.Provider>
  );
}

/** 勾选模型的合并窗口：窗口内同一 (agent, tool) 只下发一次写命令 */
const MODEL_WRITE_DEBOUNCE_MS = 250;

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
    case "claude_code":
    case "claude_desktop":
      return "anthropic_messages";
    case "dsh":
    case "opencode":
    case "mimo":
    case "hermes":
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
      : []
  );
  const [traces, setTraces] = useState<RoutingTraceItem[]>(() =>
    showMock ? INITIAL_ROUTING_TRACES : []
  );
  const [isWorkspaceReady, setIsWorkspaceReady] = useState<boolean>(showMock);
  const [hasWorkspaceSnapshot, setHasWorkspaceSnapshot] = useState<boolean>(showMock);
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
  const scheduleWriteChainRef = useRef<Map<string, Promise<void>>>(new Map());
  // 抑制「本次命令自己触发的重复刷新」，只吞自己那一次事件（见 eventRefreshGuard）
  const selfEventGuardRef = useRef<SelfEventGuard>(EMPTY_GUARD);
  const gatewayBusyRef = useRef(false);
  const [gatewayBusy, setGatewayBusy] = useState(false);
  const [detectingAgents, setDetectingAgents] = useState(false);
  const [restartingAgentId, setRestartingAgentId] = useState<TargetAgentId | null>(null);
  const appliedSeqRef = useRef(0);
  const ensureInFlightRef = useRef<Map<string, Promise<void>>>(new Map());
  const refreshingModelsRef = useRef(false);

  const notify = useCallback(
    (msg: string, tone: ToastTone = "info") => {
      onToast?.(msg, tone);
    },
    [onToast]
  );

  const applyWorkspaceState = useCallback((ws: PoolWorkspaceState) => {
    // 暴露模型的厂商名必须与后端生成对外模型 ID 用同一份解析，界面不能再按 i18n 另起一套。
    syncExposedVendorNames(ws.toolDisplayNames);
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
    setHasWorkspaceSnapshot(true);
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
    async (opts?: { accountId?: string; toolId?: string }) => {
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
          {
            accountId: opts?.accountId ?? null,
            toolId: opts?.toolId ?? null,
          }
        );
        if (seq >= appliedSeqRef.current) {
          appliedSeqRef.current = seq;
          selfEventGuardRef.current = markSelfEvent(selfEventGuardRef.current, Date.now());
          applyWorkspaceState(result.workspace);
        }
        notify(
          describeProbeResult(result, opts),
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
    async (opts?: string | { accountId?: string; toolId?: string }) => {
      if (!isTauriRuntime) return;
      const accountId = typeof opts === "string" ? opts : opts?.accountId;
      const toolId = typeof opts === "object" && opts !== null ? opts.toolId : undefined;
      const key = accountId ? `acc:${accountId}` : toolId ? `tool:${toolId}` : "__all__";
      const existing = ensureInFlightRef.current.get(key);
      if (existing) {
        return existing;
      }
      const task = (async () => {
        try {
          const { invoke } = await import("@tauri-apps/api/core");
          await invoke<EnsureUpstreamModelsResult>(
            "ensure_upstream_models_cmd",
            { accountId: accountId ?? null, toolId: toolId ?? null }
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
      // 显式登记代际号键，确保 deletePool / clearPlanConfig 遍历 modelWriteGenRef.keys() 时
      // 也能作废已经弹出正在 in-flight 的写入。
      if (!modelWriteGenRef.current.has(key)) {
        modelWriteGenRef.current.set(key, 0);
      }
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

  // 清空全部尚未落盘的模型写入并作废它们的代际号。
  // 注意：pending 写入统一是 plan 维度（键为 `plan:<poolId>:<toolId>`，见 queueModelWrite），
  // 不存在按 agent 取消的语义——解绑/改绑/清空 Agent 接线都不会改方案模型列表，无需取消。
  const cancelPendingModelWrites = useCallback(() => {
    const allKeys = new Set([
      ...pendingModelWritesRef.current.keys(),
      ...modelWriteGenRef.current.keys(),
    ]);
    for (const key of allKeys) {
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
        // 发起请求前先清脏标记；刷新期间若有新事件到来会再次置位，避免旧响应完成后吞掉新脏标记。
        trayDirty = false;
        void refreshWorkspace().then((applied) => {
          trayFlushing = false;
          if (!applied) trayDirty = true;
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
  }, [applyWorkspaceState, isTauriRuntime, notify]);const toggleProxySimulation = useCallback(() => {
    const next = !gatewayRef.current.globalProxyDetected;
    setGateway((curr) => ({ ...curr, globalProxyDetected: next }));
    notify(
      next
        ? t("pool.toast.proxyWarningEnabled")
        : t("pool.toast.proxyWarningDisabled"),
      next ? "warning" : "success"
    );
    void syncWorkspaceCommand("toggle_proxy_simulation_cmd");
  }, [notify, syncWorkspaceCommand]);const updatePool = useCallback(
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
        }
      }
      for (const key of Array.from(modelWriteGenRef.current.keys())) {
        if (key.startsWith(planPrefix)) {
          modelWriteGenRef.current.set(key, (modelWriteGenRef.current.get(key) ?? 0) + 1);
        }
      }
      if (pendingModelWritesRef.current.size === 0 && modelWriteTimerRef.current !== null) {
        window.clearTimeout(modelWriteTimerRef.current);
        modelWriteTimerRef.current = null;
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
      const inflight = modelFlushPromiseRef.current;
      void (inflight ? inflight.catch(() => undefined) : Promise.resolve()).then(() =>
        syncWorkspaceCommand("delete_account_pool", { poolId })
      );
    },
    [notify, pools, selectedPoolId, syncWorkspaceCommand]
  );

  const applyAccountPresetModels = useCallback(
    async (accountId: string): Promise<void> => {
      if (!isTauriRuntime) {
        notify(t("pool.toast.previewNoPreset"), "info");
        return;
      }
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
          t("pool.toast.presetFailed", {
            err: localizeBackendError(err instanceof Error ? err.message : String(err)),
          }),
          "error"
        );
      }
    },
    [applyWorkspaceState, isTauriRuntime, notify]
  );

  const applyToolPresetModels = useCallback(
    async (toolId: string, accountIds?: string[]): Promise<void> => {
      if (!isTauriRuntime) {
        notify(t("pool.toast.previewNoPreset"), "info");
        return;
      }
      const seq = ++opSeqRef.current;
      try {
        const { invoke } = await import("@tauri-apps/api/core");
        const ws = await invoke<PoolWorkspaceState>("apply_tool_preset_models_cmd", {
          toolId,
          accountIds: accountIds ?? null,
        });
        if (seq >= appliedSeqRef.current) {
          appliedSeqRef.current = seq;
          selfEventGuardRef.current = markSelfEvent(selfEventGuardRef.current, Date.now());
          applyWorkspaceState(ws);
        }
        const scope = accountIds
          ? new Set(accountIds)
          : null;
        const appliedCandidates = ws.candidates.filter(
          (c) => c.toolId === toolId && (!scope || scope.has(c.accountId))
        );
        const accountCount = appliedCandidates.length;
        const modelCount = appliedCandidates.reduce(
          (sum, c) => sum + (c.modelOptions?.length ?? 0),
          0
        );
        notify(
          t("pool.toast.presetAppliedBatch", { accounts: accountCount, count: modelCount }),
          "success"
        );
      } catch (err) {
        notify(
          t("pool.toast.presetFailed", {
            err: localizeBackendError(err instanceof Error ? err.message : String(err)),
          }),
          "error"
        );
      }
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
  );  const unbindAgent = useCallback(
    (agentId: TargetAgentId) => {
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
    [notify, rawBindings, syncWorkspaceCommand]
  );

  const bindAgentToPlan = useCallback(
    (
      agentId: TargetAgentId,
      poolId: string | null,
      defaultModelKey?: string | null
    ) => {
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
    [notify, syncWorkspaceCommand, unbindAgent]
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
    [applyWorkspaceState, isTauriRuntime, notify]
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
              tier: resolveMemberTierShortLabel(first.tier, t),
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
              tier: resolveMemberTierShortLabel(second.tier, t),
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
                  tier: resolveMemberTierShortLabel(first.tier, t),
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
  );const materializePoolCandidates = useCallback(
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
          exposed.length === 0
            ? b.mountedPoolIds.length > 0
              ? "paused_empty_plan"
              : "unbound"
            : resolveBindingStatusAfterModelChange(b);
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

      // 取消该方案在 250ms 防抖队列及在途刷新中的模型写入，防止旧写入回放覆盖清空结果
      const keyPrefix = `plan:${poolId}:`;
      for (const key of Array.from(pendingModelWritesRef.current.keys())) {
        if (key.startsWith(keyPrefix)) {
          pendingModelWritesRef.current.delete(key);
        }
      }
      for (const key of Array.from(modelWriteGenRef.current.keys())) {
        if (key.startsWith(keyPrefix)) {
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
          exposed.length === 0
            ? b.mountedPoolIds.length > 0
              ? "paused_empty_plan"
              : "unbound"
            : resolveBindingStatusAfterModelChange(b);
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

      const inflight = modelFlushPromiseRef.current;
      void (inflight ? inflight.catch(() => undefined) : Promise.resolve()).then(() =>
        syncWorkspaceCommand("clear_plan_config_cmd", { poolId, scope })
      );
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

      const schedKey = `${poolId}:${toolId}`;
      const prevChain = scheduleWriteChainRef.current.get(schedKey) ?? Promise.resolve();
      const nextChain = prevChain
        .catch(() => {})
        .then(async () => {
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
        });
      scheduleWriteChainRef.current.set(schedKey, nextChain);
      void nextChain;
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
      candidates,
      isWorkspaceReady,
      hasWorkspaceSnapshot,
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
      toggleProxySimulation,
      deletePool,
      applyAccountPresetModels,
      applyToolPresetModels,
      updateAgentMountedPools,
      setAgentDefaultModel,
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
      candidates,
      isWorkspaceReady,
      hasWorkspaceSnapshot,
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
      toggleProxySimulation,
      deletePool,
      applyAccountPresetModels,
      applyToolPresetModels,
      updateAgentMountedPools,
      setAgentDefaultModel,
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
      <CooldownClockProvider pools={pools}>
        {children}
      </CooldownClockProvider>
    </PoolPrototypeContext.Provider>
  );
}

export function usePoolPrototype(): PoolPrototypeContextValue {
  const ctx = useContext(PoolPrototypeContext);
  return ctx ?? DEFAULT_FALLBACK_VALUE;
}
