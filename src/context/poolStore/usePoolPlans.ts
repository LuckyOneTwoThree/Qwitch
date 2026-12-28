import { useCallback, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { t } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import { splitModelTierId } from "../../domain/modelMeta";
import { getToolBrandMeta } from "../../domain/toolRegistry";
import {
  computeAgentExposedModels,
  formatScopedModelId,
  getCatalogModelsForTool,
  splitScopedModelId,
  syncPoolModelPolicies,
} from "../../domain/poolDomain";
import { markSelfEvent, type SelfEventGuard } from "../eventRefreshGuard";
import {
  applyToolModelPlanToPool,
  resolveBindingStatusAfterModelChange,
  type PendingModelWrite,
} from "../usePoolPrototypeStore.modelPlan";
import {
  candidateScopedModels,
  resolveValidDefaultModelKey,
  safeRandomUuid,
  slugifyPoolName,
} from "./helpers";
import type {
  AccountPool,
  AgentBinding,
  PoolMember,
  TargetAgentId,
  UpstreamAccountCandidate,
} from "../../types/pool";
import type { ToastTone } from "../../types/qwitch";
import type { PoolWorkspaceState } from "./types";
import { DEFAULT_PLAN_ID } from "./types";

export function usePoolPlans({
  isTauriRuntime,
  notify,
  pools,
  setPools,
  poolsRef,
  selectedPoolIdRef,
  setSelectedPoolId,
  rawBindingsRef,
  setRawBindings,
  candidates,
  candidatesRef,
  applyWorkspaceState,
  syncWorkspaceCommand,
  cancelPendingModelWritesForPrefix,
  waitForInflightFlush,
  flushModelWrites,
  queueModelWrite,
  bindAgentToPlan,
  opSeqRef,
  appliedSeqRef,
  selfEventGuardRef,
}: {
  isTauriRuntime: boolean;
  notify: (msg: string, tone?: ToastTone) => void;
  pools: AccountPool[];
  setPools: React.Dispatch<React.SetStateAction<AccountPool[]>>;
  poolsRef: React.MutableRefObject<AccountPool[]>;
  selectedPoolIdRef: React.MutableRefObject<string>;
  setSelectedPoolId: React.Dispatch<React.SetStateAction<string>>;
  rawBindingsRef: React.MutableRefObject<AgentBinding[]>;
  setRawBindings: React.Dispatch<React.SetStateAction<AgentBinding[]>>;
  candidates: UpstreamAccountCandidate[];
  candidatesRef: React.MutableRefObject<UpstreamAccountCandidate[]>;
  applyWorkspaceState: (ws: PoolWorkspaceState) => void;
  syncWorkspaceCommand: (
    command: string,
    args?: Record<string, unknown>,
    opts?: { onBeforeApply?: () => void; shouldApply?: () => boolean }
  ) => Promise<boolean>;
  cancelPendingModelWritesForPrefix: (prefix: string) => void;
  waitForInflightFlush: () => Promise<void>;
  flushModelWrites: () => Promise<void>;
  queueModelWrite: (write: PendingModelWrite) => void;
  bindAgentToPlan: (
    agentId: TargetAgentId,
    poolId: string | null,
    defaultModelKey?: string | null
  ) => Promise<void>;
  opSeqRef: React.MutableRefObject<number>;
  appliedSeqRef: React.MutableRefObject<number>;
  selfEventGuardRef: React.MutableRefObject<SelfEventGuard>;
}) {
  const scheduleWriteChainRef = useRef<Map<string, Promise<void>>>(new Map());
  const scheduleWriteGenRef = useRef<Map<string, number>>(new Map());

  const updatePool = useCallback(
    async (poolId: string, patch: Partial<AccountPool>): Promise<boolean> => {
      setPools((prev) =>
        prev.map((p) => (p.id === poolId ? { ...p, ...patch } : p))
      );
      if (!isTauriRuntime) return true;
      return syncWorkspaceCommand("update_account_pool", {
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
    },
    [isTauriRuntime, setPools, syncWorkspaceCommand]
  );

  const deletePool = useCallback(
    async (poolId: string) => {
      const currentPools = poolsRef.current;
      if (poolId === DEFAULT_PLAN_ID || currentPools.length <= 1) {
        notify(t("agents.plan.cannotDeleteDefault"), "warning");
        return;
      }
      cancelPendingModelWritesForPrefix(`plan:${poolId}:`);
      const target = currentPools.find((p) => p.id === poolId);
      const remainingPools = currentPools.filter((p) => p.id !== poolId);
      setPools(remainingPools);
      if (selectedPoolIdRef.current === poolId) {
        const nextSelected = remainingPools[0]?.id ?? "";
        selectedPoolIdRef.current = nextSelected;
        setSelectedPoolId(nextSelected);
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
      const ok = await waitForInflightFlush().then(() =>
        syncWorkspaceCommand("delete_account_pool", { poolId })
      );
      if (ok && target) {
        notify(t("pool.toast.poolDeleted", { name: localizeBackendError(target.name) }), "warning");
      }
    },
    [
      cancelPendingModelWritesForPrefix,
      notify,
      poolsRef,
      selectedPoolIdRef,
      setPools,
      setRawBindings,
      setSelectedPoolId,
      syncWorkspaceCommand,
      waitForInflightFlush,
    ]
  );

  const applyAccountPresetModels = useCallback(
    async (accountId: string): Promise<void> => {
      if (!isTauriRuntime) {
        notify(t("pool.toast.previewNoPreset"), "info");
        return;
      }
      const seq = ++opSeqRef.current;
      try {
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
    [
      applyWorkspaceState,
      appliedSeqRef,
      isTauriRuntime,
      notify,
      opSeqRef,
      selfEventGuardRef,
    ]
  );

  const applyToolPresetModels = useCallback(
    async (toolId: string, accountIds?: string[]): Promise<void> => {
      if (!isTauriRuntime) {
        notify(t("pool.toast.previewNoPreset"), "info");
        return;
      }
      const seq = ++opSeqRef.current;
      try {
        const ws = await invoke<PoolWorkspaceState>("apply_tool_preset_models_cmd", {
          toolId,
          accountIds: accountIds ?? null,
        });
        if (seq >= appliedSeqRef.current) {
          appliedSeqRef.current = seq;
          selfEventGuardRef.current = markSelfEvent(selfEventGuardRef.current, Date.now());
          applyWorkspaceState(ws);
        }
        const scope = accountIds ? new Set(accountIds) : null;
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
    [
      applyWorkspaceState,
      appliedSeqRef,
      isTauriRuntime,
      notify,
      opSeqRef,
      selfEventGuardRef,
    ]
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
          notify(
            t("agents.plan.toastCreated", { name: localizeBackendError(res.pool.name) }),
            "success"
          );
          if (opts?.bindToAgentId) {
            await bindAgentToPlan(opts.bindToAgentId, res.pool.id);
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
        : candidatesRef.current.map((cand, idx) => ({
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
        await bindAgentToPlan(opts.bindToAgentId, created.id);
      }
      return created;
    },
    [
      applyWorkspaceState,
      appliedSeqRef,
      bindAgentToPlan,
      candidatesRef,
      isTauriRuntime,
      notify,
      opSeqRef,
      poolsRef,
      rawBindingsRef,
      selfEventGuardRef,
      setPools,
    ]
  );

  const renameRoutingPlan = useCallback(
    async (poolId: string, name: string, description?: string) => {
      const trimmed = name.trim();
      if (!trimmed) {
        notify(t("agents.plan.toastNameRequired"), "warning");
        return;
      }
      const ok = await updatePool(poolId, {
        name: trimmed,
        ...(description !== undefined ? { description: description.trim() } : {}),
      });
      if (ok) {
        notify(t("agents.plan.toastRenamed", { name: trimmed }), "success");
      }
    },
    [notify, updatePool]
  );

  const materializePoolCandidates = useCallback(
    (pool: AccountPool): AccountPool => {
      const existingAccIds = new Set(pool.members.map((m) => m.accountId));
      const missingCandidates = candidatesRef.current.filter(
        (c) => !existingAccIds.has(c.accountId)
      );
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
    [candidatesRef]
  );

  const readPlanToolEnabledModelIds = useCallback(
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
    [poolsRef]
  );

  const getPlanToolEnabledModelIds = useCallback(
    (poolId: string, toolId: string): string[] =>
      readPlanToolEnabledModelIds(poolId, toolId),
    // 身份随 pools 变化，供消费方 useMemo 依赖；实际读取走 ref 以拿到同 tick 最新值。
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [pools]
  );

  const readPlanToolAccounts = useCallback(
    (poolId: string, toolId: string): PoolMember[] => {
      const sourcePool = poolsRef.current.find((p) => p.id === poolId);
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
      for (const cand of candidatesRef.current) {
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
    [candidatesRef, poolsRef]
  );

  const getPlanToolAccounts = useCallback(
    (poolId: string, toolId: string): PoolMember[] =>
      readPlanToolAccounts(poolId, toolId),
    // 身份随 pools / candidates 变化，供消费方 useMemo 依赖；实际读取走 ref。
    // eslint-disable-next-line react-hooks/exhaustive-deps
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
        if (readPlanToolEnabledModelIds(poolId, m.toolId).length > 0) {
          toolIds.push(m.toolId);
        }
      }
      return toolIds;
    },
    // 身份随 pools 变化，供消费方 useMemo 依赖；实际读取走 ref。
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [pools]
  );

  const getAgentToolModelOptions = useCallback(
    (toolId: string) => getCatalogModelsForTool(toolId, candidates),
    [candidates]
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
    [
      materializePoolCandidates,
      poolsRef,
      queueModelWrite,
      rawBindingsRef,
      setPools,
      setRawBindings,
    ]
  );

  const selectAllPlanToolModels = useCallback(
    (poolId: string, toolId: string, filterModelIds?: string[]) => {
      const options = getCatalogModelsForTool(toolId, candidatesRef.current);
      const targetIds = filterModelIds ? filterModelIds : options.map((o) => o.id);
      const current = readPlanToolEnabledModelIds(poolId, toolId);
      const merged = filterModelIds
        ? Array.from(new Set([...current, ...targetIds]))
        : targetIds;
      setPlanToolModels(poolId, toolId, merged);
    },
    [candidatesRef, readPlanToolEnabledModelIds, setPlanToolModels]
  );

  const selectLowRatePlanToolModels = useCallback(
    (poolId: string, toolId: string) => {
      const options = getCatalogModelsForTool(toolId, candidatesRef.current);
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
    [candidatesRef, notify, setPlanToolModels]
  );

  const invertPlanToolModels = useCallback(
    (poolId: string, toolId: string, filterModelIds?: string[]) => {
      const options = getCatalogModelsForTool(toolId, candidatesRef.current);
      const scopeIds = filterModelIds ?? options.map((o) => o.id);
      const scopeSet = new Set(scopeIds);
      const current = new Set(readPlanToolEnabledModelIds(poolId, toolId));
      const next = new Set<string>();
      for (const id of current) {
        if (!scopeSet.has(id)) next.add(id);
      }
      for (const id of scopeIds) {
        if (!current.has(id)) next.add(id);
      }
      setPlanToolModels(poolId, toolId, Array.from(next));
    },
    [candidatesRef, readPlanToolEnabledModelIds, setPlanToolModels]
  );

  const clearPlanToolModels = useCallback(
    (poolId: string, toolId: string) => {
      setPlanToolModels(poolId, toolId, []);
    },
    [setPlanToolModels]
  );

  const clearPlanConfig = useCallback(
    async (poolId: string, scope: "models" | "all") => {
      const targetPool = poolsRef.current.find((p) => p.id === poolId);
      if (!targetPool) return;

      // 取消该方案在 250ms 防抖队列及在途刷新中的模型写入，防止旧写入回放覆盖清空结果
      cancelPendingModelWritesForPrefix(`plan:${poolId}:`);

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

      const planName = localizeBackendError(targetPool.name);
      const ok = await waitForInflightFlush().then(() =>
        syncWorkspaceCommand("clear_plan_config_cmd", { poolId, scope })
      );
      if (ok) {
        notify(
          scope === "all"
            ? t("agents.plan.toastClearedAllConfig", { plan: planName })
            : t("agents.plan.toastClearedAllModels", { plan: planName }),
          "success"
        );
      }
    },
    [
      cancelPendingModelWritesForPrefix,
      notify,
      poolsRef,
      rawBindingsRef,
      setPools,
      setRawBindings,
      syncWorkspaceCommand,
      waitForInflightFlush,
    ]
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
    ): Promise<void> => {
      const targetPool = poolsRef.current.find((p) => p.id === poolId);
      if (!targetPool) return Promise.resolve();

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

      const schedKey = `${poolId}:${toolId}`;
      const gen = (scheduleWriteGenRef.current.get(schedKey) ?? 0) + 1;
      scheduleWriteGenRef.current.set(schedKey, gen);
      const prevChain = scheduleWriteChainRef.current.get(schedKey) ?? Promise.resolve();
      const chain = prevChain
        .catch(() => {})
        .then(async () => {
          await flushModelWrites();
          const ok = await syncWorkspaceCommand(
            "update_plan_tool_schedule_cmd",
            {
              poolId,
              toolId,
              orderedAccountIds: orderedAccIds,
              enabledAccountIds: enabledAccIds,
              strategy: patch?.strategy ?? null,
              skipActiveClientAccount: patch?.skipActiveClientAccount ?? null,
              cooldownSeconds: patch?.cooldownSeconds ?? null,
            },
            {
              // 串行队列里只让尾部最新一次写入应用快照，避免旧响应把后续乐观改动冲掉。
              shouldApply: () => scheduleWriteGenRef.current.get(schedKey) === gen,
            }
          );
          if (ok && toastMsg) {
            notify(toastMsg, "success");
          }
        });
      const tracked = chain.finally(() => {
        if (scheduleWriteChainRef.current.get(schedKey) === tracked) {
          scheduleWriteChainRef.current.delete(schedKey);
          scheduleWriteGenRef.current.delete(schedKey);
        }
      });
      scheduleWriteChainRef.current.set(schedKey, tracked);
      return tracked;
    },
    [
      flushModelWrites,
      materializePoolCandidates,
      notify,
      poolsRef,
      setPools,
      syncWorkspaceCommand,
    ]
  );

  const promotePlanToolPrimaryAccount = useCallback(
    (poolId: string, toolId: string, accountId: string) => {
      return commitPlanToolAccountSchedule(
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
      return commitPlanToolAccountSchedule(poolId, toolId, (list) => {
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
      return commitPlanToolAccountSchedule(poolId, toolId, (list) =>
        list.map((m) => (m.accountId === accountId ? { ...m, enabled: !m.enabled } : m))
      );
    },
    [commitPlanToolAccountSchedule]
  );

  const setAllPlanToolAccountsEnabled = useCallback(
    (poolId: string, toolId: string, mode: "all" | "primary_only") => {
      return commitPlanToolAccountSchedule(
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
      return commitPlanToolAccountSchedule(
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
      return commitPlanToolAccountSchedule(poolId, toolId, (list) => list, patch);
    },
    [commitPlanToolAccountSchedule]
  );

  return {
    deletePool,
    applyAccountPresetModels,
    applyToolPresetModels,
    createRoutingPlan,
    renameRoutingPlan,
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
    getAgentToolModelOptions,
    getPlanToolEnabledModelIds,
    getPlanToolAccounts,
    getPlanConfiguredToolIds,
  };
}
