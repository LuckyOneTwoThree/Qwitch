import { t } from "../../i18n";
import {
  AVAILABLE_UPSTREAM_CANDIDATES,
  INITIAL_GATEWAY_STATE,
} from "../../data/mockPoolData";
import { getCatalogModelsForTool } from "../../domain/poolDomain";
import { FALLBACK_EMPTY_TRACE } from "./simulation";
import type {
  PoolAgentActivityState,
  PoolBindingsState,
  PoolCandidatesState,
  PoolGatewayBusyState,
  PoolGatewayState,
  PoolModelRefreshState,
  PoolPoolsState,
  PoolPrototypeActions,
  PoolPrototypeContextValue,
  PoolPrototypeGetters,
  PoolTracesState,
  PoolWorkspaceStatusState,
} from "./types";

export const DEFAULT_ACTIONS: PoolPrototypeActions = {
  refreshWorkspace: async () => false,
  refreshUpstreamModels: async () => {},
  ensureUpstreamModels: async () => {},
  toggleGateway: async () => {},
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
  toggleAgentOption: () => {},
  detectAgentEnvironment: async () => {},
  refreshAgentRunning: () => {},
  runPoolSimulation: async () => ({
    trace: FALLBACK_EMPTY_TRACE,
  }),
  createRoutingPlan: async () => null,
  renameRoutingPlan: () => {},
  bindAgentToPlan: () => {},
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

export const DEFAULT_GETTERS: PoolPrototypeGetters = {
  getAgentToolModelOptions: (toolId: string) =>
    getCatalogModelsForTool(toolId, AVAILABLE_UPSTREAM_CANDIDATES),
  getPlanBoundAgents: () => [],
  getPlanToolEnabledModelIds: () => [],
  getPlanToolAccounts: () => [],
  getPlanConfiguredToolIds: () => [],
};

export const DEFAULT_GATEWAY_STATE: PoolGatewayState = {
  gateway: INITIAL_GATEWAY_STATE,
};

export const DEFAULT_GATEWAY_BUSY_STATE: PoolGatewayBusyState = {
  gatewayBusy: false,
};

export const DEFAULT_POOLS_STATE: PoolPoolsState = {
  pools: [],
};

export const DEFAULT_CANDIDATES_STATE: PoolCandidatesState = {
  candidates: [],
};

export const DEFAULT_WORKSPACE_STATUS_STATE: PoolWorkspaceStatusState = {
  isWorkspaceReady: false,
  hasWorkspaceSnapshot: false,
};

export const DEFAULT_MODEL_REFRESH_STATE: PoolModelRefreshState = {
  isRefreshingModels: false,
};

export const DEFAULT_BINDINGS_STATE: PoolBindingsState = {
  agentBindings: [],
};

export const DEFAULT_AGENT_ACTIVITY_STATE: PoolAgentActivityState = {
  restartingAgentId: null,
  detectingAgents: false,
};

export const DEFAULT_TRACES_STATE: PoolTracesState = {
  traces: [],
};

export const DEFAULT_FALLBACK_VALUE: PoolPrototypeContextValue = {
  isTauriRuntime: false,
  ...DEFAULT_GATEWAY_STATE,
  ...DEFAULT_GATEWAY_BUSY_STATE,
  ...DEFAULT_POOLS_STATE,
  ...DEFAULT_CANDIDATES_STATE,
  ...DEFAULT_WORKSPACE_STATUS_STATE,
  ...DEFAULT_MODEL_REFRESH_STATE,
  ...DEFAULT_BINDINGS_STATE,
  ...DEFAULT_AGENT_ACTIVITY_STATE,
  ...DEFAULT_TRACES_STATE,
  ...DEFAULT_ACTIONS,
  ...DEFAULT_GETTERS,
};
