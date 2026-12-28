import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { t } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import { syncExposedVendorNames } from "../../domain/toolRegistry";
import {
  EMPTY_GUARD,
  consumeAllSelfEvents,
  markSelfEvent,
  type SelfEventGuard,
} from "../eventRefreshGuard";
import {
  AVAILABLE_UPSTREAM_CANDIDATES,
  INITIAL_GATEWAY_STATE,
  INITIAL_POOLS,
  INITIAL_ROUTING_TRACES,
} from "../../data/mockPoolData";
import { createInitialAgentBindings } from "../../data/mockAgentBindings";
import {
  reapplyPendingModelWrites,
  type PendingModelWrite,
} from "../usePoolPrototypeStore.modelPlan";
import { describeProbeResult, probeTone } from "./probeText";
import { deepEqual } from "./helpers";
import type {
  AccountPool,
  AgentBinding,
  GatewayRuntimeState,
  RoutingTraceItem,
  UpstreamAccountCandidate,
} from "../../types/pool";
import type { ToastTone } from "../../types/qwitch";
import type {
  EnsureUpstreamModelsResult,
  PoolWorkspaceState,
  RefreshUpstreamModelsResult,
} from "./types";

export function usePoolWorkspace({
  isTauriRuntime,
  showMock,
  notify,
  pendingModelWritesRef,
}: {
  isTauriRuntime: boolean;
  showMock: boolean;
  notify: (msg: string, tone?: ToastTone) => void;
  pendingModelWritesRef: React.MutableRefObject<Map<string, PendingModelWrite>>;
}) {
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

  const gatewayRef = useRef<GatewayRuntimeState>(gateway);
  gatewayRef.current = gateway;
  const poolsRef = useRef<AccountPool[]>(pools);
  poolsRef.current = pools;
  const rawBindingsRef = useRef<AgentBinding[]>(rawBindings);
  rawBindingsRef.current = rawBindings;
  const candidatesRef = useRef<UpstreamAccountCandidate[]>(candidates);
  candidatesRef.current = candidates;
  const selectedPoolIdRef = useRef<string>(selectedPoolId);
  selectedPoolIdRef.current = selectedPoolId;
  // 命令响应乱序保护：仅应用「不小于已应用序号」的快照，避免旧响应覆盖新状态。
  const opSeqRef = useRef(0);
  const appliedSeqRef = useRef(0);
  // 抑制「本次命令自己触发的重复刷新」，只吞自己那一次事件（见 eventRefreshGuard）
  const selfEventGuardRef = useRef<SelfEventGuard>(EMPTY_GUARD);
  const ensureInFlightRef = useRef<Map<string, Promise<void>>>(new Map());
  const refreshingModelsRef = useRef(false);

  const applyWorkspaceState = useCallback(
    (ws: PoolWorkspaceState) => {
      // 暴露模型的厂商名必须与后端生成对外模型 ID 用同一份解析，界面不能再按 i18n 另起一套。
      syncExposedVendorNames(ws.toolDisplayNames);
      // IPC 快照每次反序列化都是新引用：内容未变的切片保留旧引用，
      // 否则无关切片也会换引用，让只订阅自身字段的消费方跟着重渲。
      setGateway((prev) => (deepEqual(prev, ws.gateway) ? prev : ws.gateway));
      // 未落库的模型勾选必须重放到新快照上：模型勾选有 250ms 防抖窗口，
      // 窗口内回流的后端快照会把乐观更新整份覆盖掉，导致「勾了两个只生效一个」。
      setPools((prev) => {
        const next = reapplyPendingModelWrites(
          ws.pools,
          ws.agentBindings,
          pendingModelWritesRef.current
        );
        return deepEqual(prev, next) ? prev : next;
      });
      setCandidates((prev) => (deepEqual(prev, ws.candidates) ? prev : ws.candidates));
      setRawBindings((prev) => (deepEqual(prev, ws.agentBindings) ? prev : ws.agentBindings));
      setTraces((prev) => (deepEqual(prev, ws.traces) ? prev : ws.traces));
      setIsWorkspaceReady(true);
      setHasWorkspaceSnapshot(true);
      const prevSelected = selectedPoolIdRef.current;
      const nextSelected = ws.pools.some((p) => p.id === prevSelected)
        ? prevSelected
        : (ws.pools[0]?.id ?? "");
      selectedPoolIdRef.current = nextSelected;
      setSelectedPoolId(nextSelected);
    },
    [pendingModelWritesRef]
  );

  const refreshWorkspace = useCallback(async (): Promise<boolean> => {
    if (!isTauriRuntime) return false;
    const seq = ++opSeqRef.current;
    try {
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
        notify(describeProbeResult(result, opts), probeTone(result));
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
          await invoke<EnsureUpstreamModelsResult>("ensure_upstream_models_cmd", {
            accountId: accountId ?? null,
            toolId: toolId ?? null,
          });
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
    async (
      command: string,
      args?: Record<string, unknown>,
      opts?: { onBeforeApply?: () => void; shouldApply?: () => boolean }
    ): Promise<boolean> => {
      if (!isTauriRuntime) return true;
      const seq = ++opSeqRef.current;
      try {
        const ws = await invoke<PoolWorkspaceState>(command, args);
        if (seq >= appliedSeqRef.current) {
          appliedSeqRef.current = seq;
          // 命令已返回最新快照：随后由本次 emit 触发的事件刷新是纯重复劳动
          // （再构建一遍 200KB 全量快照）。登记一次「待跳过」，只吞掉自己那一次。
          selfEventGuardRef.current = markSelfEvent(selfEventGuardRef.current, Date.now());
          if (opts?.shouldApply && !opts.shouldApply()) {
            return true;
          }
          opts?.onBeforeApply?.();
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

  return {
    gateway,
    setGateway,
    gatewayRef,
    pools,
    setPools,
    poolsRef,
    selectedPoolId,
    setSelectedPoolId,
    selectedPoolIdRef,
    candidates,
    setCandidates,
    candidatesRef,
    rawBindings,
    setRawBindings,
    rawBindingsRef,
    traces,
    setTraces,
    isWorkspaceReady,
    setIsWorkspaceReady,
    hasWorkspaceSnapshot,
    setHasWorkspaceSnapshot,
    isRefreshingModels,
    setIsRefreshingModels,
    opSeqRef,
    appliedSeqRef,
    selfEventGuardRef,
    applyWorkspaceState,
    refreshWorkspace,
    refreshUpstreamModels,
    ensureUpstreamModels,
    syncWorkspaceCommand,
  };
}
