import { useCallback, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { t, useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import {
  buildAgentConfigSnippets,
  computeAgentExposedModels,
} from "../../domain/poolDomain";
import { markSelfEvent, type SelfEventGuard } from "../eventRefreshGuard";
import { stabilizeByKey } from "../stableRefs";
import { resolveValidDefaultModelKey } from "./helpers";
import type {
  AccountPool,
  AgentBinding,
  AgentBindingOptions,
  GatewayRuntimeState,
  TargetAgentId,
} from "../../types/pool";
import type { ToastTone } from "../../types/qwitch";
import type { PoolWorkspaceState } from "./types";

function localizeFailedEntry(entry: string): string {
  const sep = entry.indexOf(": ");
  if (sep < 0) return localizeBackendError(entry);
  return `${entry.slice(0, sep + 2)}${localizeBackendError(entry.slice(sep + 2))}`;
}

export function usePoolBindings({
  isTauriRuntime,
  notify,
  rawBindings,
  setRawBindings,
  rawBindingsRef,
  pools,
  poolsRef,
  gateway,
  applyWorkspaceState,
  refreshWorkspace,
  syncWorkspaceCommand,
  cancelPendingModelWrites,
  opSeqRef,
  appliedSeqRef,
  selfEventGuardRef,
}: {
  isTauriRuntime: boolean;
  notify: (msg: string, tone?: ToastTone) => void;
  rawBindings: AgentBinding[];
  setRawBindings: React.Dispatch<React.SetStateAction<AgentBinding[]>>;
  rawBindingsRef: React.MutableRefObject<AgentBinding[]>;
  pools: AccountPool[];
  poolsRef: React.MutableRefObject<AccountPool[]>;
  gateway: GatewayRuntimeState;
  applyWorkspaceState: (ws: PoolWorkspaceState) => void;
  refreshWorkspace: () => Promise<boolean>;
  syncWorkspaceCommand: (command: string, args?: Record<string, unknown>) => Promise<boolean>;
  cancelPendingModelWrites: () => void;
  opSeqRef: React.MutableRefObject<number>;
  appliedSeqRef: React.MutableRefObject<number>;
  selfEventGuardRef: React.MutableRefObject<SelfEventGuard>;
}) {
  const { resolvedLocale } = useI18n();
  const [detectingAgents, setDetectingAgents] = useState(false);
  const detectingAgentsRef = useRef(false);
  const [restartingAgentId, setRestartingAgentId] = useState<TargetAgentId | null>(null);
  const restartingAgentIdRef = useRef<TargetAgentId | null>(null);
  const lastRunningErrorToastAtRef = useRef(0);

  const gatewayRef = useRef(gateway);
  gatewayRef.current = gateway;
  // Tauri 下后端快照已带磁盘探测出的 snippet，gateway 变化不应让整份绑定重算。
  const gatewayForBindings = isTauriRuntime ? null : gateway;
  const prevAgentBindingsRef = useRef<AgentBinding[]>([]);

  // 实时同步每个 Agent 的多号池配置 Diff 与代理预警（Tauri 模式优先保留 Rust 磁盘探测结果）
  const agentBindings = useMemo<AgentBinding[]>(() => {
    const effectiveGateway =
      isTauriRuntime || !gatewayForBindings ? gatewayRef.current : gatewayForBindings;
    // 顺序由后端注册表快照决定（内置在前、外部入口按 ID 排序），前端不再维护静态顺序表。
    const next = rawBindings.map((binding) => {
      const validPoolIds = binding.mountedPoolIds.filter((pid) =>
        pools.some((p) => p.id === pid)
      );
      const validDefaultKey = resolveValidDefaultModelKey(
        binding.agentId,
        validPoolIds,
        binding.defaultModelKey,
        pools
      );
      const localizedRestartHint = binding.restartHint
        ? localizeBackendError(binding.restartHint, 0, resolvedLocale)
        : undefined;
      const localizedDriftReason = binding.driftReason
        ? localizeBackendError(binding.driftReason, 0, resolvedLocale)
        : undefined;
      const localizedProxyWarning = binding.proxyWarning
        ? localizeBackendError(binding.proxyWarning, 0, resolvedLocale)
        : undefined;
      if (isTauriRuntime && (binding.beforeSnippet || binding.afterSnippet)) {
        return {
          ...binding,
          mountedPoolIds: validPoolIds,
          defaultModelKey: validDefaultKey,
          restartHint: localizedRestartHint,
          driftReason: localizedDriftReason,
          proxyWarning: localizedProxyWarning,
        };
      }
      const snippets = buildAgentConfigSnippets(
        binding.agentId,
        validPoolIds,
        validDefaultKey,
        pools,
        effectiveGateway,
        binding.options,
        binding.status === "drifted"
      );
      const proxyWarning =
        binding.agentId === "codex_desktop" && effectiveGateway.globalProxyDetected
          ? t("pool.hint.proxy502")
          : localizedProxyWarning;
      return {
        ...binding,
        mountedPoolIds: validPoolIds,
        defaultModelKey: validDefaultKey,
        restartHint: localizedRestartHint,
        driftReason: localizedDriftReason,
        proxyWarning,
        ...snippets,
      };
    });
    const stabilized = stabilizeByKey(
      prevAgentBindingsRef.current,
      next,
      (binding) => binding.agentId
    );
    prevAgentBindingsRef.current = stabilized;
    return stabilized;
  }, [rawBindings, pools, gatewayForBindings, isTauriRuntime, resolvedLocale]);

  const getPlanBoundAgents = useCallback(
    (poolId: string): AgentBinding[] =>
      agentBindings.filter((b) => b.mountedPoolIds.includes(poolId)),
    [agentBindings]
  );

  const applyMountedPoolsLocally = useCallback(
    (
      agentId: TargetAgentId,
      mountedPoolIds: string[],
      nextDefaultModelKey?: string | null
    ) => {
      const currentPools = poolsRef.current;
      const uniqueIds = Array.from(new Set(mountedPoolIds)).filter((id) =>
        currentPools.some((p) => p.id === id)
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
          const needsRestart = b.running && b.requiresRestartOnGatewayChange === true;
          const nextDefault = resolveValidDefaultModelKey(
            agentId,
            uniqueIds,
            nextDefaultModelKey ?? b.defaultModelKey,
            currentPools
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
      return uniqueIds;
    },
    [poolsRef, setRawBindings]
  );

  const updateAgentMountedPools = useCallback(
    async (
      agentId: TargetAgentId,
      mountedPoolIds: string[],
      nextDefaultModelKey?: string | null
    ) => {
      const uniqueIds = applyMountedPoolsLocally(
        agentId,
        mountedPoolIds,
        nextDefaultModelKey
      );
      const ok = await syncWorkspaceCommand("update_agent_mounted_pools_cmd", {
        agentId,
        mountedPoolIds: uniqueIds,
        defaultModelKey: nextDefaultModelKey ?? null,
      });
      if (!ok) return;
      const agentName =
        rawBindingsRef.current.find((b) => b.agentId === agentId)?.name ?? agentId;
      notify(
        uniqueIds.length === 0
          ? t("pool.toast.agentMountRestored", { name: agentName })
          : t("pool.toast.agentMountUpdated", { name: agentName, count: uniqueIds.length }),
        uniqueIds.length === 0 ? "info" : "success"
      );
    },
    [applyMountedPoolsLocally, notify, rawBindingsRef, syncWorkspaceCommand]
  );

  const setAgentDefaultModel = useCallback(
    async (agentId: TargetAgentId, modelKey: string) => {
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
      const ok = await syncWorkspaceCommand("set_agent_default_model_cmd", {
        agentId,
        modelKey,
      });
      if (ok) {
        notify(t("pool.toast.defaultModelSwitched", { model: modelName }), "success");
      }
    },
    [notify, setRawBindings, syncWorkspaceCommand]
  );

  const unbindAgent = useCallback(
    async (agentId: TargetAgentId) => {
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
      const agentName =
        rawBindingsRef.current.find((b) => b.agentId === agentId)?.name ?? agentId;
      const ok = await syncWorkspaceCommand("unbind_agent_cmd", { agentId });
      if (ok) {
        notify(
          agentId === "codex_desktop"
            ? t("pool.toast.restoredTopLevel", { name: agentName })
            : t("pool.toast.restoredOriginal", { name: agentName }),
          "info"
        );
      }
    },
    [notify, rawBindingsRef, setRawBindings, syncWorkspaceCommand]
  );

  const bindAgentToPlan = useCallback(
    async (
      agentId: TargetAgentId,
      poolId: string | null,
      defaultModelKey?: string | null
    ) => {
      const targetId = poolId?.trim() || null;
      if (!targetId) {
        await unbindAgent(agentId);
        return;
      }
      const targetPool = poolsRef.current.find((p) => p.id === targetId);
      if (!targetPool) return;

      const agentName =
        rawBindingsRef.current.find((b) => b.agentId === agentId)?.name ?? agentId;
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
      const ok = await syncWorkspaceCommand("bind_agent_to_plan_cmd", {
        agentId,
        poolId: targetId,
        defaultModelKey: defaultModelKey ?? null,
      });
      if (!ok) return;
      notify(
        exposed.length === 0
          ? t("agents.plan.toastBoundBlank", {
              agent: agentName,
              plan: localizeBackendError(targetPool.name),
            })
          : t("agents.plan.toastBound", {
              agent: agentName,
              plan: localizeBackendError(targetPool.name),
            }),
        "success"
      );
    },
    [notify, poolsRef, rawBindingsRef, setRawBindings, syncWorkspaceCommand, unbindAgent]
  );

  const clearAgentWiring = useCallback(
    (agentId: TargetAgentId, mode: "restore" | "force") => {
      if (!isTauriRuntime) return;
      void (async () => {
        const seq = ++opSeqRef.current;
        try {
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
          notify(
            t("pool.toast.clearFailed", {
              err: localizeBackendError(err instanceof Error ? err.message : String(err)),
            }),
            "error"
          );
        }
      })();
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

  const clearAllAgentWiring = useCallback(
    (mode: "restore" | "force", stopGateway: boolean) => {
      if (!isTauriRuntime) return;
      cancelPendingModelWrites();
      void (async () => {
        const seq = ++opSeqRef.current;
        try {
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
              t("pool.toast.clearSomeFailed", {
                cleared: res.cleared.length,
                failed: res.failed.length,
                names: res.failed.map(localizeFailedEntry).join(t("pool.probe.reasonSep")),
              }),
              "error"
            );
          } else {
            notify(t("pool.toast.clearAllDone", { count: res.cleared.length }), "success");
          }
        } catch (err) {
          notify(
            t("pool.toast.clearAllFailed", {
              err: localizeBackendError(err instanceof Error ? err.message : String(err)),
            }),
            "error"
          );
        }
      })();
    },
    [
      applyWorkspaceState,
      appliedSeqRef,
      cancelPendingModelWrites,
      isTauriRuntime,
      notify,
      opSeqRef,
      selfEventGuardRef,
    ]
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
      const agentName =
        rawBindingsRef.current.find((b) => b.agentId === agentId)?.name ?? agentId;
      // 乐观更新先行、命令后到：必须返回 Promise 让调用方能真正等待，
      // 否则「一键修复」的并发守卫只是 400ms 定时器，后端请求仍在飞就能再次点击。
      // 失败时 syncWorkspaceCommand 会弹错误 toast 并 refreshWorkspace 回正乐观状态。
      const ok = await syncWorkspaceCommand("repair_agent_drift_cmd", { agentId });
      if (ok) notify(t("pool.toast.driftFixed", { name: agentName }), "success");
      return ok;
    },
    [notify, rawBindingsRef, setRawBindings, syncWorkspaceCommand]
  );

  const restartAgentClient = useCallback(
    async (agentId: TargetAgentId) => {
      if (restartingAgentIdRef.current) return;
      restartingAgentIdRef.current = agentId;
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
              : t("pool.toast.restartedPreview", {
                  action: wasRunning
                    ? t("pool.toast.actionRestarted")
                    : t("pool.toast.actionStarted"),
                  name: agentName,
                }),
            "info"
          );
          return;
        }
        const seq = ++opSeqRef.current;
        const ws = await invoke<PoolWorkspaceState>("restart_agent_client_cmd", { agentId });
        if (seq >= appliedSeqRef.current) {
          appliedSeqRef.current = seq;
          selfEventGuardRef.current = markSelfEvent(selfEventGuardRef.current, Date.now());
          applyWorkspaceState(ws);
        }
        if (agentId === "opencode") {
          notify(t("pool.toast.opencodeTerminalNoRestart"), "info");
        } else if (agentId === "codex_desktop") {
          notify(
            t("pool.toast.codexRestarted", {
              action: wasRunning
                ? t("pool.toast.actionRestarted")
                : t("pool.toast.actionStarted"),
            }),
            "success"
          );
        } else {
          notify(
            t("pool.toast.gatewayConfigApplied", {
              action: wasRunning
                ? t("pool.toast.actionRestarted")
                : t("pool.toast.actionStarted"),
              name: agentName,
            }),
            "success"
          );
        }
      } catch (err) {
        notify(
          t("pool.toast.restartAgentFailed", {
            name: agentName,
            err: localizeBackendError(err instanceof Error ? err.message : String(err)),
          }),
          "error"
        );
        void refreshWorkspace();
      } finally {
        restartingAgentIdRef.current = null;
        setRestartingAgentId(null);
      }
    },
    [
      applyWorkspaceState,
      appliedSeqRef,
      isTauriRuntime,
      notify,
      opSeqRef,
      rawBindingsRef,
      refreshWorkspace,
      selfEventGuardRef,
      setRawBindings,
    ]
  );

  const toggleAgentOption = useCallback(
    async (agentId: TargetAgentId, key: keyof AgentBindingOptions) => {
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
          return {
            ...b,
            options: nextOptions,
          };
        })
      );
      const ok = await syncWorkspaceCommand("toggle_agent_option_cmd", { agentId, key });
      if (ok) {
        notify(t("pool.toast.agentOptionsUpdated"), "info");
      }
    },
    [notify, setRawBindings, syncWorkspaceCommand]
  );

  const detectAgentEnvironment = useCallback(async () => {
    if (detectingAgentsRef.current) return;
    detectingAgentsRef.current = true;
    setDetectingAgents(true);
    try {
      if (!isTauriRuntime) {
        notify(t("pool.toast.previewReDetected"), "info");
        return;
      }
      const seq = ++opSeqRef.current;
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
        t("pool.toast.reDetectFailed", {
          err: localizeBackendError(err instanceof Error ? err.message : String(err)),
        }),
        "error"
      );
    } finally {
      detectingAgentsRef.current = false;
      setDetectingAgents(false);
    }
  }, [
    applyWorkspaceState,
    appliedSeqRef,
    isTauriRuntime,
    notify,
    opSeqRef,
  ]);

  // 轻量刷新各目标应用「运行中/未运行」状态（同步自动清除已关闭或已手动重启的「待重启生效」）
  const refreshAgentRunning = useCallback(() => {
    if (!isTauriRuntime) return;
    void (async () => {
      try {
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
      } catch (err) {
        // 运行态徽标是「要不要重启客户端」的判断依据，检测失败不能静默；
        // 但托盘每 12s 轮询一次，对持续性错误做 60s 提示节流避免 Toast 刷屏。
        console.warn("[Qwitch] detect_agent_running_cmd failed:", err);
        const now = Date.now();
        if (now - lastRunningErrorToastAtRef.current >= 60_000) {
          lastRunningErrorToastAtRef.current = now;
          notify(
            t("toast.agentRunningCheckFailed", {
              err: localizeBackendError(err instanceof Error ? err.message : String(err)),
            }),
            "error"
          );
        }
      }
    })();
  }, [isTauriRuntime, notify, setRawBindings]);

  return {
    agentBindings,
    restartingAgentId,
    detectingAgents,
    getPlanBoundAgents,
    updateAgentMountedPools,
    setAgentDefaultModel,
    unbindAgent,
    bindAgentToPlan,
    clearAgentWiring,
    clearAllAgentWiring,
    repairAgentDrift,
    restartAgentClient,
    toggleAgentOption,
    detectAgentEnvironment,
    refreshAgentRunning,
  };
}
