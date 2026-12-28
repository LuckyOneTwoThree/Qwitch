import React, { useCallback, useMemo, useRef } from "react";
import type { ToastTone } from "../../types/qwitch";
import type { PendingModelWrite } from "../usePoolPrototypeStore.modelPlan";
import { detectTauriRuntime } from "./helpers";
import { usePoolWorkspace } from "./usePoolWorkspace";
import { useModelWriteQueue } from "./useModelWriteQueue";
import { usePoolGateway } from "./usePoolGateway";
import { usePoolBindings } from "./usePoolBindings";
import { usePoolPlans } from "./usePoolPlans";
import { usePoolSimulation } from "./usePoolSimulation";
import {
  PoolActionsContext,
  PoolAgentActivityContext,
  PoolBindingsContext,
  PoolCandidatesContext,
  PoolGatewayBusyContext,
  PoolGatewayContext,
  PoolGettersContext,
  PoolModelRefreshContext,
  PoolPoolsContext,
  PoolRuntimeContext,
  PoolTracesContext,
  PoolWorkspaceStatusContext,
} from "./contexts";
import { CooldownClockProvider } from "./cooldownClock";
import type { PoolPrototypeActions, PoolPrototypeGetters } from "./types";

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
  const onToastRef = useRef(onToast);
  onToastRef.current = onToast;
  const notify = useCallback((msg: string, tone: ToastTone = "info") => {
    onToastRef.current?.(msg, tone);
  }, []);
  const pendingModelWritesRef = useRef<Map<string, PendingModelWrite>>(new Map());

  const workspace = usePoolWorkspace({
    isTauriRuntime,
    showMock,
    notify,
    pendingModelWritesRef,
  });
  const modelWrites = useModelWriteQueue({
    syncWorkspaceCommand: workspace.syncWorkspaceCommand,
    notify,
    pendingModelWritesRef,
    refreshWorkspace: workspace.refreshWorkspace,
  });
  const gateway = usePoolGateway({
    isTauriRuntime,
    notify,
    gatewayRef: workspace.gatewayRef,
    setGateway: workspace.setGateway,
    applyWorkspaceState: workspace.applyWorkspaceState,
    refreshWorkspace: workspace.refreshWorkspace,
    syncWorkspaceCommand: workspace.syncWorkspaceCommand,
    rawBindingsRef: workspace.rawBindingsRef,
    opSeqRef: workspace.opSeqRef,
    appliedSeqRef: workspace.appliedSeqRef,
    selfEventGuardRef: workspace.selfEventGuardRef,
  });
  const bindings = usePoolBindings({
    isTauriRuntime,
    notify,
    rawBindings: workspace.rawBindings,
    setRawBindings: workspace.setRawBindings,
    rawBindingsRef: workspace.rawBindingsRef,
    pools: workspace.pools,
    poolsRef: workspace.poolsRef,
    gateway: workspace.gateway,
    applyWorkspaceState: workspace.applyWorkspaceState,
    refreshWorkspace: workspace.refreshWorkspace,
    syncWorkspaceCommand: workspace.syncWorkspaceCommand,
    cancelPendingModelWrites: modelWrites.cancelPendingModelWrites,
    opSeqRef: workspace.opSeqRef,
    appliedSeqRef: workspace.appliedSeqRef,
    selfEventGuardRef: workspace.selfEventGuardRef,
  });
  const plans = usePoolPlans({
    isTauriRuntime,
    notify,
    pools: workspace.pools,
    setPools: workspace.setPools,
    poolsRef: workspace.poolsRef,
    selectedPoolIdRef: workspace.selectedPoolIdRef,
    setSelectedPoolId: workspace.setSelectedPoolId,
    rawBindingsRef: workspace.rawBindingsRef,
    setRawBindings: workspace.setRawBindings,
    candidates: workspace.candidates,
    candidatesRef: workspace.candidatesRef,
    applyWorkspaceState: workspace.applyWorkspaceState,
    syncWorkspaceCommand: workspace.syncWorkspaceCommand,
    cancelPendingModelWritesForPrefix: modelWrites.cancelPendingModelWritesForPrefix,
    waitForInflightFlush: modelWrites.waitForInflightFlush,
    flushModelWrites: modelWrites.flushModelWrites,
    queueModelWrite: modelWrites.queueModelWrite,
    bindAgentToPlan: bindings.bindAgentToPlan,
    opSeqRef: workspace.opSeqRef,
    appliedSeqRef: workspace.appliedSeqRef,
    selfEventGuardRef: workspace.selfEventGuardRef,
  });
  const simulation = usePoolSimulation({
    isTauriRuntime,
    notify,
    poolsRef: workspace.poolsRef,
    setTraces: workspace.setTraces,
    setPools: workspace.setPools,
    setRawBindings: workspace.setRawBindings,
    refreshWorkspace: workspace.refreshWorkspace,
  });

  const actions = useMemo<PoolPrototypeActions>(
    () => ({
      refreshWorkspace: workspace.refreshWorkspace,
      refreshUpstreamModels: workspace.refreshUpstreamModels,
      ensureUpstreamModels: workspace.ensureUpstreamModels,
      toggleGateway: gateway.toggleGateway,
      updateGatewayPort: gateway.updateGatewayPort,
      checkGatewayPort: gateway.checkGatewayPort,
      restartRunningDesktopAgents: gateway.restartRunningDesktopAgents,
      toggleProxySimulation: gateway.toggleProxySimulation,
      deletePool: plans.deletePool,
      applyAccountPresetModels: plans.applyAccountPresetModels,
      applyToolPresetModels: plans.applyToolPresetModels,
      updateAgentMountedPools: bindings.updateAgentMountedPools,
      setAgentDefaultModel: bindings.setAgentDefaultModel,
      unbindAgent: bindings.unbindAgent,
      clearAgentWiring: bindings.clearAgentWiring,
      clearAllAgentWiring: bindings.clearAllAgentWiring,
      repairAgentDrift: bindings.repairAgentDrift,
      restartAgentClient: bindings.restartAgentClient,
      toggleAgentOption: bindings.toggleAgentOption,
      detectAgentEnvironment: bindings.detectAgentEnvironment,
      refreshAgentRunning: bindings.refreshAgentRunning,
      runPoolSimulation: simulation.runPoolSimulation,
      createRoutingPlan: plans.createRoutingPlan,
      renameRoutingPlan: plans.renameRoutingPlan,
      bindAgentToPlan: bindings.bindAgentToPlan,
      setPlanToolModels: plans.setPlanToolModels,
      selectAllPlanToolModels: plans.selectAllPlanToolModels,
      selectLowRatePlanToolModels: plans.selectLowRatePlanToolModels,
      invertPlanToolModels: plans.invertPlanToolModels,
      clearPlanToolModels: plans.clearPlanToolModels,
      clearPlanConfig: plans.clearPlanConfig,
      promotePlanToolPrimaryAccount: plans.promotePlanToolPrimaryAccount,
      reorderPlanToolAccount: plans.reorderPlanToolAccount,
      togglePlanToolAccountEnabled: plans.togglePlanToolAccountEnabled,
      setAllPlanToolAccountsEnabled: plans.setAllPlanToolAccountsEnabled,
      sortPlanToolAccountsByQuota: plans.sortPlanToolAccountsByQuota,
      updatePlanToolRoutingOptions: plans.updatePlanToolRoutingOptions,
    }),
    [
      workspace.refreshWorkspace,
      workspace.refreshUpstreamModels,
      workspace.ensureUpstreamModels,
      gateway.toggleGateway,
      gateway.updateGatewayPort,
      gateway.checkGatewayPort,
      gateway.restartRunningDesktopAgents,
      gateway.toggleProxySimulation,
      plans.deletePool,
      plans.applyAccountPresetModels,
      plans.applyToolPresetModels,
      bindings.updateAgentMountedPools,
      bindings.setAgentDefaultModel,
      bindings.unbindAgent,
      bindings.clearAgentWiring,
      bindings.clearAllAgentWiring,
      bindings.repairAgentDrift,
      bindings.restartAgentClient,
      bindings.toggleAgentOption,
      bindings.detectAgentEnvironment,
      bindings.refreshAgentRunning,
      simulation.runPoolSimulation,
      plans.createRoutingPlan,
      plans.renameRoutingPlan,
      bindings.bindAgentToPlan,
      plans.setPlanToolModels,
      plans.selectAllPlanToolModels,
      plans.selectLowRatePlanToolModels,
      plans.invertPlanToolModels,
      plans.clearPlanToolModels,
      plans.clearPlanConfig,
      plans.promotePlanToolPrimaryAccount,
      plans.reorderPlanToolAccount,
      plans.togglePlanToolAccountEnabled,
      plans.setAllPlanToolAccountsEnabled,
      plans.sortPlanToolAccountsByQuota,
      plans.updatePlanToolRoutingOptions,
    ]
  );

  const getters = useMemo<PoolPrototypeGetters>(
    () => ({
      getAgentToolModelOptions: plans.getAgentToolModelOptions,
      getPlanBoundAgents: bindings.getPlanBoundAgents,
      getPlanToolEnabledModelIds: plans.getPlanToolEnabledModelIds,
      getPlanToolAccounts: plans.getPlanToolAccounts,
      getPlanConfiguredToolIds: plans.getPlanConfiguredToolIds,
    }),
    [
      plans.getAgentToolModelOptions,
      bindings.getPlanBoundAgents,
      plans.getPlanToolEnabledModelIds,
      plans.getPlanToolAccounts,
      plans.getPlanConfiguredToolIds,
    ]
  );

  const gatewayValue = useMemo(() => ({ gateway: workspace.gateway }), [workspace.gateway]);
  const gatewayBusyValue = useMemo(
    () => ({ gatewayBusy: gateway.gatewayBusy }),
    [gateway.gatewayBusy]
  );
  const poolsValue = useMemo(() => ({ pools: workspace.pools }), [workspace.pools]);
  const candidatesValue = useMemo(
    () => ({ candidates: workspace.candidates }),
    [workspace.candidates]
  );
  const workspaceStatusValue = useMemo(
    () => ({
      isWorkspaceReady: workspace.isWorkspaceReady,
      hasWorkspaceSnapshot: workspace.hasWorkspaceSnapshot,
    }),
    [workspace.isWorkspaceReady, workspace.hasWorkspaceSnapshot]
  );
  const modelRefreshValue = useMemo(
    () => ({ isRefreshingModels: workspace.isRefreshingModels }),
    [workspace.isRefreshingModels]
  );
  const bindingsValue = useMemo(
    () => ({ agentBindings: bindings.agentBindings }),
    [bindings.agentBindings]
  );
  const agentActivityValue = useMemo(
    () => ({
      restartingAgentId: bindings.restartingAgentId,
      detectingAgents: bindings.detectingAgents,
    }),
    [bindings.restartingAgentId, bindings.detectingAgents]
  );
  const tracesValue = useMemo(() => ({ traces: workspace.traces }), [workspace.traces]);

  return (
    <PoolRuntimeContext.Provider value={isTauriRuntime}>
      <PoolActionsContext.Provider value={actions}>
        <PoolGettersContext.Provider value={getters}>
          <PoolGatewayContext.Provider value={gatewayValue}>
            <PoolGatewayBusyContext.Provider value={gatewayBusyValue}>
              <PoolPoolsContext.Provider value={poolsValue}>
                <PoolCandidatesContext.Provider value={candidatesValue}>
                  <PoolWorkspaceStatusContext.Provider value={workspaceStatusValue}>
                    <PoolModelRefreshContext.Provider value={modelRefreshValue}>
                      <PoolBindingsContext.Provider value={bindingsValue}>
                        <PoolAgentActivityContext.Provider value={agentActivityValue}>
                          <PoolTracesContext.Provider value={tracesValue}>
                            <CooldownClockProvider pools={workspace.pools}>
                              {children}
                            </CooldownClockProvider>
                          </PoolTracesContext.Provider>
                        </PoolAgentActivityContext.Provider>
                      </PoolBindingsContext.Provider>
                    </PoolModelRefreshContext.Provider>
                  </PoolWorkspaceStatusContext.Provider>
                </PoolCandidatesContext.Provider>
              </PoolPoolsContext.Provider>
            </PoolGatewayBusyContext.Provider>
          </PoolGatewayContext.Provider>
        </PoolGettersContext.Provider>
      </PoolActionsContext.Provider>
    </PoolRuntimeContext.Provider>
  );
}
