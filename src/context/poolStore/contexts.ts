import { createContext, useContext, useMemo } from "react";
import {
  DEFAULT_ACTIONS,
  DEFAULT_AGENT_ACTIVITY_STATE,
  DEFAULT_BINDINGS_STATE,
  DEFAULT_CANDIDATES_STATE,
  DEFAULT_FALLBACK_VALUE,
  DEFAULT_GATEWAY_BUSY_STATE,
  DEFAULT_GATEWAY_STATE,
  DEFAULT_GETTERS,
  DEFAULT_MODEL_REFRESH_STATE,
  DEFAULT_POOLS_STATE,
  DEFAULT_TRACES_STATE,
  DEFAULT_WORKSPACE_STATUS_STATE,
} from "./defaults";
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

export const PoolRuntimeContext = createContext<boolean>(false);
export const PoolActionsContext = createContext<PoolPrototypeActions>(DEFAULT_ACTIONS);
export const PoolGettersContext = createContext<PoolPrototypeGetters>(DEFAULT_GETTERS);
export const PoolGatewayContext = createContext<PoolGatewayState>(DEFAULT_GATEWAY_STATE);
export const PoolGatewayBusyContext = createContext<PoolGatewayBusyState>(
  DEFAULT_GATEWAY_BUSY_STATE
);
export const PoolPoolsContext = createContext<PoolPoolsState>(DEFAULT_POOLS_STATE);
export const PoolCandidatesContext = createContext<PoolCandidatesState>(
  DEFAULT_CANDIDATES_STATE
);
export const PoolWorkspaceStatusContext = createContext<PoolWorkspaceStatusState>(
  DEFAULT_WORKSPACE_STATUS_STATE
);
export const PoolModelRefreshContext = createContext<PoolModelRefreshState>(
  DEFAULT_MODEL_REFRESH_STATE
);
export const PoolBindingsContext = createContext<PoolBindingsState>(DEFAULT_BINDINGS_STATE);
export const PoolAgentActivityContext = createContext<PoolAgentActivityState>(
  DEFAULT_AGENT_ACTIVITY_STATE
);
export const PoolTracesContext = createContext<PoolTracesState>(DEFAULT_TRACES_STATE);

export function usePoolRuntime(): boolean {
  return useContext(PoolRuntimeContext);
}

export function usePoolActions(): PoolPrototypeActions {
  return useContext(PoolActionsContext);
}

export function usePoolGetters(): PoolPrototypeGetters {
  return useContext(PoolGettersContext);
}

export function usePoolGateway(): PoolGatewayState {
  return useContext(PoolGatewayContext);
}

export function usePoolGatewayBusy(): PoolGatewayBusyState {
  return useContext(PoolGatewayBusyContext);
}

export function usePoolPools(): PoolPoolsState {
  return useContext(PoolPoolsContext);
}

export function usePoolCandidates(): PoolCandidatesState {
  return useContext(PoolCandidatesContext);
}

export function usePoolWorkspaceStatus(): PoolWorkspaceStatusState {
  return useContext(PoolWorkspaceStatusContext);
}

export function usePoolModelRefresh(): PoolModelRefreshState {
  return useContext(PoolModelRefreshContext);
}

export function usePoolBindings(): PoolBindingsState {
  return useContext(PoolBindingsContext);
}

export function usePoolAgentActivity(): PoolAgentActivityState {
  return useContext(PoolAgentActivityContext);
}

export function usePoolTraces(): PoolTracesState {
  return useContext(PoolTracesContext);
}

/** 兼容旧调用方：订阅全部切片，返回完整上下文值。新代码优先使用按切片拆分的 hook。 */
export function usePoolPrototype(): PoolPrototypeContextValue {
  const isTauriRuntime = usePoolRuntime();
  const actions = usePoolActions();
  const getters = usePoolGetters();
  const { gateway } = usePoolGateway();
  const { gatewayBusy } = usePoolGatewayBusy();
  const { pools } = usePoolPools();
  const { candidates } = usePoolCandidates();
  const { isWorkspaceReady, hasWorkspaceSnapshot } = usePoolWorkspaceStatus();
  const { isRefreshingModels } = usePoolModelRefresh();
  const { agentBindings } = usePoolBindings();
  const { restartingAgentId, detectingAgents } = usePoolAgentActivity();
  const { traces } = usePoolTraces();

  return useMemo<PoolPrototypeContextValue>(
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
      gatewayBusy,
      restartingAgentId,
      detectingAgents,
      ...actions,
      ...getters,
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
      gatewayBusy,
      restartingAgentId,
      detectingAgents,
      actions,
      getters,
    ]
  );
}

export { DEFAULT_FALLBACK_VALUE };
