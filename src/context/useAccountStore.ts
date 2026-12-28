/**
 * 关于下方若干 `eslint-disable react-hooks/exhaustive-deps` 的说明：
 *
 * 被省略的依赖全部是**引用恒定**的值，纳入依赖数组不会改变行为，只会增加噪音：
 * - `appSettingsRef` / `pendingAutoClaimRef` / `pendingAccountIdsRef` 等：`useRef`
 *   返回的对象在整个组件生命周期内引用不变；
 * - `setBatchProgress` / `setSwitchDialog`：`useState` 的 setter，React 保证引用稳定。
 *
 * 这些依赖刻意不写入数组，是为了让 effect 只在**真正需要重新订阅**的条件
 * （如 `isTauriRuntime`、`syncFromBackend` 等回调身份）变化时重跑，避免因
 * ref/setter 被误当作变化源而频繁重建事件监听。
 */
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getMockAccounts, getMockAdapters } from "../data/mockStoreLoader";
import { reloadPluginCatalog } from "../domain/pluginCatalog";
import { t } from "../i18n";
import { accountDisplayLabel } from "../domain/accountLabel";
import { localizeBackendError } from "../i18n/backendErrors";
import { stabilizeByKey } from "./stableRefs";
import {
  getClaimReadiness,
  getEffectiveClaimStatus,
  isAccountClaimBlockedByMissingSnapshot,
  isManualClaimOnlyTool,
  selectAutoClaimCandidateIds,
  selectClaimCandidates,
  selectManualUnknownClaimIds,
  toCstDayKey,
} from "../domain/selectors";
import type {
  AccountSummary,
  ActionLogItem,
  ActionLogStats,
  AdapterManifest,
  AppSettings,
  AppUpdateInfo,
  AuthMethod,
  BatchProgressState,
  ClientHostStatus,
  LocalAccountPreview,
  ProfileInspectResult,
  SwitchDialogState,
  ToolId,
} from "../types/qwitch";

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

interface UseAccountStoreDeps {
  isTauriRuntime: boolean;
  isTrayWindow: boolean;
  showToast: (message: string, tone?: "success" | "error" | "warning" | "info") => void;
  checkAppUpdate: (options?: { force?: boolean; silent?: boolean }) => Promise<AppUpdateInfo | null>;
  appendLog: (entry: Omit<ActionLogItem, "id" | "createdAt">) => void;
  refreshLogs: (targetScope?: "active" | "archived") => Promise<void>;
  requestSnapshot: () => { seq: number; scope: "active" | "archived"; limit: number };
  commitSnapshot: (
    list: ActionLogItem[],
    stats: ActionLogStats,
    seq: number,
    scope: "active" | "archived"
  ) => void;
  logScope: "active" | "archived";
  resetPagination: () => void;
  jitterRangeMs: [number, number];
  appSettings: AppSettings;
  appSettingsRef: React.MutableRefObject<AppSettings>;
  applyIncomingSettings: (raw?: Partial<AppSettings> | null, forceDrafts?: boolean) => void;
  batchProgress: BatchProgressState | null;
  setBatchProgress: React.Dispatch<React.SetStateAction<BatchProgressState | null>>;
  switchDialog: SwitchDialogState;
  setSwitchDialog: React.Dispatch<React.SetStateAction<SwitchDialogState>>;
  pendingAutoClaimRef: React.MutableRefObject<boolean>;
}

/**
 * Account 域 store（四 store 中的主 store）：账号池、客户端状态、查额/领取/切号/导入，
 * 以及后端事件监听、定时自动刷新等编排。依赖注入 Log / Settings / Feedback 三个 store。
 */
/** 切号结果：快照是否写入、客户端存活是否确认、补充说明 */
interface SwitchDesktopAccountResult {
  switched: boolean;
  livenessConfirmed: boolean;
  note?: string | null;
}

export function useAccountStore({
  isTauriRuntime,
  isTrayWindow,
  showToast,
  checkAppUpdate,
  appendLog,
  refreshLogs,
  requestSnapshot,
  commitSnapshot,
  logScope,
  resetPagination,
  jitterRangeMs,
  appSettings,
  appSettingsRef,
  applyIncomingSettings,
  batchProgress,
  setBatchProgress,
  switchDialog,
  setSwitchDialog,
  pendingAutoClaimRef,
}: UseAccountStoreDeps) {
  const [isInitializing, setIsInitializing] = useState<boolean>(isTauriRuntime);
  /** 是否成功取到过账号快照：读取失败时的空集合不能当作「确实没有账号」 */
  const [hasAccountSnapshot, setHasAccountSnapshot] = useState<boolean>(!isTauriRuntime);
  // 经 loader 取值：生产构建下 getMock* 恒返回空集合，不会出现假账号
  const [adapters, setAdapters] = useState<AdapterManifest[]>(() =>
    isTauriRuntime ? [] : getMockAdapters()
  );
  const [accounts, setAccounts] = useState<AccountSummary[]>(() =>
    isTauriRuntime ? [] : getMockAccounts()
  );
  const [clientStatuses, setClientStatuses] = useState<Record<string, ClientHostStatus>>({});
  const [cstDayKey, setCstDayKey] = useState<string>(() => toCstDayKey(Date.now()));
  const cstDayKeyRef = useRef(cstDayKey);
  cstDayKeyRef.current = cstDayKey;

  // 账号/适配器全量同步的请求序号：用于丢弃「先发出但后返回」的过期响应
  const accountSyncSeqRef = useRef(0);
  // 定向增量刷新按账号记录请求序号：同一账号并发刷新时只接受最新一次响应
  const accountSummarySeqRef = useRef(0);
  const accountSummaryRequestSeqRef = useRef<Record<string, number>>({});
  const didMountLogsRef = useRef(false);
  const syncDebounceTimerRef = useRef<number | null>(null);
  const accountSyncTimerRef = useRef<number | null>(null);
  const pendingAccountIdsRef = useRef<Set<string>>(new Set());
  const pendingFullAccountSyncRef = useRef(false);
  const accountsRef = useRef(accounts);
  accountsRef.current = accounts;
  const adaptersRef = useRef(adapters);
  adaptersRef.current = adapters;
  const clientStatusesRef = useRef(clientStatuses);
  clientStatusesRef.current = clientStatuses;
  const batchRunningRef = useRef(Boolean(batchProgress?.running));
  batchRunningRef.current = Boolean(batchProgress?.running);
  const switchDialogRef = useRef(switchDialog);
  switchDialogRef.current = switchDialog;
  const trayDirtyRef = useRef(false);
  const trayDirtyVersionRef = useRef(0);
  const markTrayDirty = useCallback(() => {
    trayDirtyRef.current = true;
    trayDirtyVersionRef.current += 1;
  }, []);
  const batchLaunchLockRef = useRef(false);
  const batchLaunchLockTimerRef = useRef<number | null>(null);
  const clearBatchLaunchLockTimer = useCallback(() => {
    if (batchLaunchLockTimerRef.current !== null) {
      window.clearTimeout(batchLaunchLockTimerRef.current);
      batchLaunchLockTimerRef.current = null;
    }
  }, []);
  const coldSwitchDetectSeqRef = useRef(0);
  const coldSwitchSubmittingRef = useRef(false);
  const coldSwitchDoneTimerRef = useRef<number | null>(null);
  const startupAutoRunDoneRef = useRef(false);
  const migrationFrozenRef = useRef(false);
  const updateCheckDoneRef = useRef(false);
  const settingsLoadedRef = useRef(false);
  const logsDebounceTimerRef = useRef<number | null>(null);
  const autoClaimTimerRef = useRef<number | null>(null);
  const clientRefreshTimerRef = useRef<number | null>(null);


  useEffect(() => {
    return () => {
      if (syncDebounceTimerRef.current !== null) {
        window.clearTimeout(syncDebounceTimerRef.current);
      }
      if (coldSwitchDoneTimerRef.current !== null) {
        window.clearTimeout(coldSwitchDoneTimerRef.current);
      }
    };
  }, []);



  const switchableAdapterIdsKey = useMemo(
    () =>
      adapters
        .filter((a) => a.capabilities.supportsClientSwitch)
        .map((a) => a.id)
        .sort()
        .join(","),
    [adapters]
  );

  const refreshClientStatuses = useCallback(
    async (toolIds?: ToolId[]) => {
      const targets =
        toolIds ??
        (switchableAdapterIdsKey ? switchableAdapterIdsKey.split(",") : []);

      if (targets.length === 0) return;

      if (isTauriRuntime) {
        // 批量命令只做一次进程快照，避免对每个工具各 spawn 一次 ps/pgrep
        let statuses: ClientHostStatus[] = [];
        let batchFailed = false;
        try {
          statuses = await invoke<ClientHostStatus[]>("detect_client_status_batch", {
            toolIds: targets,
          });
        } catch {
          batchFailed = true;
          statuses = [];
        }
        const byId = new Map(statuses.map((status) => [status.toolId, status]));
        setClientStatuses((prev) => {
          const nextEntries = targets.map((tid) => {
            const found = byId.get(tid);
            if (found) return [tid, found] as const;
            if (batchFailed && prev[tid]) return [tid, prev[tid]] as const;
            return [
              tid,
              { toolId: tid, isRunning: true, runningState: "unknown" } as ClientHostStatus,
            ] as const;
          });
          let changed = false;
          for (const [tid, status] of nextEntries) {
            const cur = prev[tid];
            if (
              !cur ||
              cur.isRunning !== status.isRunning ||
              cur.runningState !== status.runningState ||
              cur.executablePath !== status.executablePath ||
              cur.detectedUntrustedPath !== status.detectedUntrustedPath ||
              cur.configDir !== status.configDir
            ) {
              changed = true;
              break;
            }
          }
          if (!changed) return prev;
          return {
            ...prev,
            ...Object.fromEntries(nextEntries),
          };
        });
        return;
      }

      const mockEntries = targets.map((tid) => [
        tid,
        {
          toolId: tid,
          executablePath:
            tid === "trae_cn"
              ? "/Applications/Trae CN.app"
              : tid === "workbuddy"
                ? "/Applications/WorkBuddy.app"
                : tid === "workbuddy_ai"
                  ? "/Applications/WorkBuddy AI.app"
                  : tid === "minimax_code_cn"
                  ? "/Applications/MiniMax.app"
                  : tid === "lobsterai"
                    ? "/Applications/LobsterAI.app"
                    : tid === "doubaowork"
                      ? "/Applications/DoubaoWork.app"
                      : "/Applications/Qoder.app",
          configDir:
            tid === "workbuddy_ai"
              ? "~/.workbuddy-ai/auth"
              : tid === "minimax_code_cn"
                ? "~/.minimax"
                : tid === "lobsterai"
                ? "~/Library/Application Support/LobsterAI"
                : tid === "doubaowork"
                  ? "~/Library/Application Support/DoubaoWork"
                  : `~/Library/Application Support/${tid}`,
          isRunning: tid === "trae_cn",
        } satisfies ClientHostStatus,
      ]);
      setClientStatuses((prev) => ({
        ...prev,
        ...Object.fromEntries(mockEntries),
      }));
    },
    [isTauriRuntime, switchableAdapterIdsKey]
  );

  // 校正“本机使用中”标记：读取桌面端真实登录账号后对齐（启动时执行一次）
  const reconcileActiveAccounts = useCallback(async () => {
    if (!isTauriRuntime) return;
    try {
      await invoke("reconcile_active_accounts");
    } catch {
      // 尽力而为，失败不影响主流程
    }
  }, [isTauriRuntime]);

  const syncFromBackend = useCallback(async (): Promise<boolean> => {
    if (!isTauriRuntime) return false;
    const { seq, scope, limit } = requestSnapshot();
    accountSyncSeqRef.current += 1;
    const accountSeq = accountSyncSeqRef.current;
    try {
      const [adList, accList, logList, stats, settings] = await Promise.all([
        invoke<AdapterManifest[]>("list_adapters"),
        invoke<AccountSummary[]>("list_accounts", { toolId: null }),
        isTrayWindow
          ? Promise.resolve([] as ActionLogItem[])
          : invoke<ActionLogItem[]>("get_action_logs", {
              scope,
              limit,
              offset: 0,
              beforeId: null,
            }),
        isTrayWindow
          ? Promise.resolve<ActionLogStats>({
              activeCount: 0,
              archivedCount: 0,
              failedActiveCount: 0,
              noiseActiveCount: 0,
            })
          : invoke<ActionLogStats>("get_action_log_stats"),
        invoke<AppSettings>("get_app_settings"),
      ]);
      // 账号/适配器同样需要序号守卫：并发调用（如事件去抖与手动刷新重叠）时，
      // 先发出但后返回的旧响应会覆盖新状态，表现为「已删除的账号又回来」。
      if (accountSeq !== accountSyncSeqRef.current) {
        return false;
      }
      // IPC 每次返回全新对象；内容未变时复用旧引用，避免下游 memo 全部失效。
      setAdapters((prev) => stabilizeByKey(prev, adList, (a) => a.id));
      setAccounts((prev) => stabilizeByKey(prev, accList, (a) => a.id));
      setHasAccountSnapshot(true);
      commitSnapshot(logList, stats, seq, scope);
      // 设置只在首次加载时应用；后续后台同步不得覆盖用户未保存的草稿
      // （远端真实变更经 settings-updated 事件单独下发）
      if (!settingsLoadedRef.current) {
        settingsLoadedRef.current = true;
        applyIncomingSettings(settings, true);
      }
      return true;
    } catch (err) {
      showToast(t("toast.accountSyncFailed", { err: localizeBackendError(String(err)) }), "error");
      return false;
    } finally {
      if (accountSeq === accountSyncSeqRef.current) {
        setIsInitializing(false);
      }
    }
  }, [applyIncomingSettings, commitSnapshot, isTauriRuntime, isTrayWindow, requestSnapshot, showToast]);

  // 定向增量刷新若干账号（`qwitch://account-updated` 后只取被改动账号），
  // 任一 id 取不到（如删除/工具级事件传的是 tool_id）则回退全量同步以保持一致。
  // 全量同步用 `accountSyncSeqRef` 丢弃过期响应；增量刷新按账号记录请求序号，
  // 同一账号并发刷新时只接受最新一次响应，避免先发后到的旧数据覆盖新状态。
  const refreshAccountSummaries = useCallback(
    async (ids: string[]): Promise<boolean> => {
      if (!isTauriRuntime || ids.length === 0) return false;
      const baseFullSeq = accountSyncSeqRef.current;
      const requestSeq = ++accountSummarySeqRef.current;
      const requestedIds = Array.from(new Set(ids));
      for (const id of requestedIds) {
        accountSummaryRequestSeqRef.current[id] = requestSeq;
      }
      try {
        const fetched = await Promise.all(
          requestedIds.map((id) =>
            invoke<AccountSummary>("get_account_summary", { accountId: id }).catch(() => null)
          )
        );
        if (baseFullSeq !== accountSyncSeqRef.current) {
          return false;
        }
        const current = fetched.filter(
          (_item, index) =>
            accountSummaryRequestSeqRef.current[requestedIds[index]] === requestSeq
        );
        if (current.length === 0) {
          return false;
        }
        if (current.some((a) => a === null)) {
          return syncFromBackend();
        }
        const list = current as AccountSummary[];
        setAccounts((prev) => {
          const byId = new Map(list.map((a) => [a.id, a] as const));
          // 若本次更新含某个工具新的本机使用中账号，清除本地同工具下其他账号的旧标记，
          // 防止切号/本机导入/状态校正后跨窗口同时出现多个「使用中」账号。
          const activeByTool = new Map<string, string>();
          for (const item of list) {
            if (item.isActiveOnClient) {
              activeByTool.set(item.toolId, item.id);
            }
          }
          const prevIds = new Set(prev.map((p) => p.id));
          const updated = prev.map((p) => {
            const incoming = byId.get(p.id);
            if (incoming) return incoming;
            const activeId = activeByTool.get(p.toolId);
            if (activeId && activeId !== p.id && p.isActiveOnClient) {
              return { ...p, isActiveOnClient: false };
            }
            return p;
          });
          const added = list.filter((a) => !prevIds.has(a.id));
          return stabilizeByKey(prev, [...added, ...updated], (a) => a.id);
        });
        return true;
      } catch (err) {
        showToast(t("toast.accountTargetedRefreshFailed", { err: localizeBackendError(String(err)) }), "error");
        return syncFromBackend();
      }
    },
    [isTauriRuntime, showToast, syncFromBackend]
  );

  useEffect(() => {
    if (!isTauriRuntime) return;
    if (!didMountLogsRef.current) {
      didMountLogsRef.current = true;
      return;
    }
    resetPagination();
    void refreshLogs(logScope);
  }, [isTauriRuntime, logScope, refreshLogs, resetPagination]);

  useEffect(() => {
    if (!isTauriRuntime) return;
    void (async () => {
      if (!isTrayWindow) {
        await reconcileActiveAccounts();
      }
      await syncFromBackend();
    })();

    let cancelled = false;
    const unlisteners: Array<() => void> = [];

    const register = <T,>(
      event: string,
      handler: (payload: T) => void
    ) => {
      void listen<T>(event, (ev) => handler(ev.payload))
        .then((fn) => {
          if (cancelled) {
            fn();
          } else {
            unlisteners.push(fn);
          }
        })
        .catch((err) => console.warn(t("dev.listenFailed", { event }), err));
    };

    let trayFlushing = false;
    const flushTrayDirty = () => {
      if (
        !cancelled &&
        !trayFlushing &&
        isTrayWindow &&
        trayDirtyRef.current &&
        typeof document !== "undefined" &&
        document.visibilityState === "visible"
      ) {
        trayFlushing = true;
        // 发起请求前先清脏标记；若刷新期间又有新事件到来会再次置位，避免完成后把新事件吞掉。
        const version = trayDirtyVersionRef.current;
        trayDirtyRef.current = false;
        void syncFromBackend().then((applied) => {
          trayFlushing = false;
          if (!applied && trayDirtyVersionRef.current === version) {
            trayDirtyRef.current = true;
          }
        });
      }
    };
    if (isTrayWindow && typeof document !== "undefined") {
      document.addEventListener("visibilitychange", flushTrayDirty);
    }
    if (isTrayWindow && typeof window !== "undefined") {
      window.addEventListener("focus", flushTrayDirty);
    }

    const scheduleSync = () => {
      if (
        isTrayWindow &&
        typeof document !== "undefined" &&
        document.visibilityState === "hidden"
      ) {
        markTrayDirty();
        return;
      }
      if (syncDebounceTimerRef.current !== null) {
        window.clearTimeout(syncDebounceTimerRef.current);
      }
      syncDebounceTimerRef.current = window.setTimeout(() => {
        syncDebounceTimerRef.current = null;
        void syncFromBackend();
      }, 120);
    };

    register<BatchProgressState>("qwitch://batch-progress", (payload) => {
      setBatchProgress(payload);
      // 自动领取的启动锁由这里接管释放：首条进度事件即证明批量已被
      // batchProgress.running 守卫接管，launch 锁使命完成。
      clearBatchLaunchLockTimer();
      batchLaunchLockRef.current = false;
      if (!payload.running) {
        scheduleSync();
        if (
          payload.action === "refresh" &&
          !isTrayWindow &&
          pendingAutoClaimRef.current
        ) {
          pendingAutoClaimRef.current = false;
          if (appSettingsRef.current.autoClaimDaily) {
            if (autoClaimTimerRef.current !== null) {
              window.clearTimeout(autoClaimTimerRef.current);
            }
            autoClaimTimerRef.current = window.setTimeout(() => {
              autoClaimTimerRef.current = null;
              void triggerAutoClaimAvailableRef.current();
            }, 250);
          }
        }
      }
    });

    register<string>("qwitch://account-updated", (payload) => {
      if (payload) {
        pendingAccountIdsRef.current.add(payload);
      } else {
        pendingFullAccountSyncRef.current = true;
      }
      if (accountSyncTimerRef.current !== null) {
        window.clearTimeout(accountSyncTimerRef.current);
      }
      accountSyncTimerRef.current = window.setTimeout(() => {
        accountSyncTimerRef.current = null;
        const needFull = pendingFullAccountSyncRef.current;
        pendingFullAccountSyncRef.current = false;
        const ids = Array.from(pendingAccountIdsRef.current);
        pendingAccountIdsRef.current.clear();
        if (
          isTrayWindow &&
          typeof document !== "undefined" &&
          document.visibilityState === "hidden"
        ) {
          markTrayDirty();
          return;
        }
        const version = trayDirtyVersionRef.current;
        const clearIfUnchanged = (applied: boolean) => {
          if (applied && trayDirtyVersionRef.current === version) {
            trayDirtyRef.current = false;
          }
        };
        if (needFull || ids.length === 0) {
          void syncFromBackend().then(clearIfUnchanged);
        } else {
          void refreshAccountSummaries(ids).then(clearIfUnchanged);
        }
      }, 100);
    });

    register<string>("qwitch://oauth-error", (msg) => {
      // 后端发来的是 ERR_* 协议码（可能带 |detail），按当前语种渲染；
      // 旧版中文串不带 ERR_ 前缀，会原样透传（兼容）。
      showToast(localizeBackendError(msg), "error");
    });

    // 插件集合变更（安装/卸载/启停/排序）会改变可用适配器与账号归属；
    // 托盘是独立 webview，命令返回值只更新发起方，必须让每个窗口都重拉目录与账号池。
    register<unknown>("qwitch://plugins-updated", () => {
      void reloadPluginCatalog();
      scheduleSync();
    });

    register<{ accountId: string; phase: SwitchDialogState["phase"] }>(
      "qwitch://switch-progress",
      (payload) => {
        setSwitchDialog((prev) =>
          prev.account && prev.account.id === payload.accountId
            ? { ...prev, phase: payload.phase }
            : prev
        );
      }
    );

    register<AppSettings>("qwitch://settings-updated", (payload) => {
      applyIncomingSettings(payload);
    });

    void invoke<boolean>("get_migration_freeze_status")
      .then((frozen) => {
        if (!cancelled) {
          migrationFrozenRef.current = Boolean(frozen);
        }
      })
      .catch(() => {});

    register<boolean>("qwitch://migration-freeze-changed", (frozen) => {
      migrationFrozenRef.current = Boolean(frozen);
    });

    if (!isTrayWindow) {
      register<unknown>("qwitch://logs-updated", () => {
        if (logsDebounceTimerRef.current !== null) {
          window.clearTimeout(logsDebounceTimerRef.current);
        }
        logsDebounceTimerRef.current = window.setTimeout(() => {
          logsDebounceTimerRef.current = null;
          void refreshLogs();
        }, 150);
      });
    }

    return () => {
      cancelled = true;
      if (autoClaimTimerRef.current !== null) {
        window.clearTimeout(autoClaimTimerRef.current);
        autoClaimTimerRef.current = null;
      }
      if (clientRefreshTimerRef.current !== null) {
        window.clearTimeout(clientRefreshTimerRef.current);
        clientRefreshTimerRef.current = null;
      }
      if (syncDebounceTimerRef.current !== null) {
        window.clearTimeout(syncDebounceTimerRef.current);
        syncDebounceTimerRef.current = null;
      }
      if (accountSyncTimerRef.current !== null) {
        window.clearTimeout(accountSyncTimerRef.current);
        accountSyncTimerRef.current = null;
      }
      // eslint-disable-next-line react-hooks/exhaustive-deps -- 省略的均为 useRef/useState setter，引用恒定（见文件头说明）
      pendingAccountIdsRef.current.clear();
      clearBatchLaunchLockTimer();
      if (logsDebounceTimerRef.current !== null) {
        window.clearTimeout(logsDebounceTimerRef.current);
        logsDebounceTimerRef.current = null;
      }
      for (const unlisten of unlisteners) {
        unlisten();
      }
      if (isTrayWindow && typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", flushTrayDirty);
      }
      if (isTrayWindow && typeof window !== "undefined") {
        window.removeEventListener("focus", flushTrayDirty);
      }
    };
  // eslint-disable-next-line react-hooks/exhaustive-deps -- 省略的均为 useRef/useState setter，引用恒定（见文件头说明）
  }, [applyIncomingSettings, isTrayWindow, isTauriRuntime, markTrayDirty, reconcileActiveAccounts, refreshAccountSummaries, refreshLogs, showToast, syncFromBackend]);

  // 回到 Qwitch 窗口时自动复核“本机当前账号”（限频，避免频繁重读客户端文件）
  useEffect(() => {
    if (!isTauriRuntime || isTrayWindow) return;
    let last = 0;
    const onFocus = () => {
      const now = Date.now();
      if (now - last < 10_000) return;
      last = now;
      void reconcileActiveAccounts().then(() => syncFromBackend());
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [isTauriRuntime, isTrayWindow, reconcileActiveAccounts, syncFromBackend]);

  const refreshAccountQuota = useCallback(
    async (accountId: string) => {
      const target = accountsRef.current.find((a) => a.id === accountId);
      if (!target) return;

      if (isTauriRuntime) {
        try {
          await invoke("refresh_account_quota", { accountId });
          await syncFromBackend();
          showToast(t("toast.accountQuotaRefreshed", { label: accountDisplayLabel(target, t) }), "success");
        } catch (err) {
          await syncFromBackend();
          showToast(t("toast.accountRefreshFailed", { err: localizeBackendError(String(err)) }), "error");
        }
        return;
      }

      await sleep(450);
      const now = new Date().toISOString();
      setAccounts((prev) =>
        prev.map((acc) =>
          acc.id === accountId && acc.latestQuota
            ? { ...acc, updatedAt: now, latestQuota: { ...acc.latestQuota, fetchedAt: now } }
            : acc
        )
      );
      appendLog({
        accountId,
        toolId: target.toolId,
        actionType: "query",
        resultStatus: "success",
        messageSanitized: t(
          "log.msg.query.refreshed",
          { label: accountDisplayLabel(target, t), uid: target.uidMasked },
          "zh-CN"
        ),
        messageKey: "log.msg.query.refreshed",
        messageParams: JSON.stringify({
          label: accountDisplayLabel(target, t),
          uid: target.uidMasked,
        }),
      });
      showToast(t("toast.accountQuotaRefreshed", { label: accountDisplayLabel(target, t) }), "success");
    },
    [appendLog, isTauriRuntime, showToast, syncFromBackend]
  );

  /**
   * 批量刷新额度：串行调用单账号刷新命令，但只在整批结束后同步一次后端状态、
   * 弹一条汇总 toast。避免 N 个账号触发 N 次全量回读和 N 条互相覆盖的提示。
   */
  const refreshAccountQuotas = useCallback(
    async (accountIds: string[]): Promise<{ success: number; failed: number }> => {
      const targets = accountIds
        .map((id) => accountsRef.current.find((a) => a.id === id))
        .filter((a): a is AccountSummary => Boolean(a));
      if (targets.length === 0) return { success: 0, failed: 0 };

      if (!isTauriRuntime) {
        await sleep(450);
        const now = new Date().toISOString();
        const ids = new Set(targets.map((a) => a.id));
        setAccounts((prev) =>
          prev.map((acc) =>
            ids.has(acc.id) && acc.latestQuota
              ? { ...acc, updatedAt: now, latestQuota: { ...acc.latestQuota, fetchedAt: now } }
              : acc
          )
        );
        showToast(t("toast.accountQuotaBatchRefreshed", { count: targets.length }), "success");
        return { success: targets.length, failed: 0 };
      }

      let success = 0;
      let failed = 0;
      for (const target of targets) {
        try {
          await invoke("refresh_account_quota", { accountId: target.id });
          success += 1;
        } catch {
          failed += 1;
        }
      }
      await syncFromBackend();
      if (failed === 0) {
        showToast(t("toast.accountQuotaBatchRefreshed", { count: success }), "success");
      } else {
        showToast(
          t("toast.accountBatchPartialFailed", { success, failed }),
          success === 0 ? "error" : "warning"
        );
      }
      return { success, failed };
    },
    [isTauriRuntime, showToast, syncFromBackend]
  );

  const refreshAllQuotas = useCallback(
    async (toolId?: ToolId): Promise<boolean> => {
      if (batchRunningRef.current || batchLaunchLockRef.current) {
        showToast(t("toast.accountBatchBusy"), "warning");
        return false;
      }

      const candidates = accountsRef.current.filter((a) => {
        if (toolId && a.toolId !== toolId) return false;
        if (a.status !== "active" || a.hasApiToken === false) return false;
        const adapter = adaptersRef.current.find((ad) => ad.id === a.toolId);
        return adapter?.capabilities.supportsQuotaQuery === true;
      });

      if (candidates.length === 0) {
        showToast(t("toast.accountBatchNoEligible"), "info");
        return false;
      }

      if (isTauriRuntime) {
        batchLaunchLockRef.current = true;
        setBatchProgress({
          action: "refresh",
          running: true,
          total: candidates.length,
          completed: 0,
          currentLabel: candidates[0].label,
          phase: "checking",
        });
        try {
          await invoke("refresh_quota_batch", {
            accountIds: candidates.map((c) => c.id),
          });
          return true;
        } catch (err) {
          setBatchProgress(null);
          showToast(t("toast.accountBatchRefreshStartFailed", { err: localizeBackendError(String(err)) }), "error");
          return false;
        } finally {
          batchLaunchLockRef.current = false;
        }
      }

      batchLaunchLockRef.current = true;
      try {
        setBatchProgress({
          action: "refresh",
          running: true,
          total: candidates.length,
          completed: 0,
          currentLabel: candidates[0].label,
          phase: "checking",
        });

        for (let i = 0; i < candidates.length; i++) {
          const acc = candidates[i];
          setBatchProgress({
            action: "refresh",
            running: true,
            total: candidates.length,
            completed: i,
            currentLabel: accountDisplayLabel(acc, t),
            phase: "checking",
          });
          await sleep(320);
          const now = new Date().toISOString();
          setAccounts((prev) =>
            prev.map((item) =>
              item.id === acc.id && item.latestQuota
                ? { ...item, updatedAt: now, latestQuota: { ...item.latestQuota, fetchedAt: now } }
                : item
            )
          );
          appendLog({
            accountId: acc.id,
            toolId: acc.toolId,
            actionType: "query",
            resultStatus: "success",
            messageSanitized: t(
              "log.msg.query.refreshed",
              { label: accountDisplayLabel(acc, t), uid: acc.uidMasked },
              "zh-CN"
            ),
            messageKey: "log.msg.query.refreshed",
            messageParams: JSON.stringify({ label: accountDisplayLabel(acc, t), uid: acc.uidMasked }),
          });

          if (i < candidates.length - 1) {
            setBatchProgress({
              action: "refresh",
              running: true,
              total: candidates.length,
              completed: i + 1,
              phase: "jitter_wait",
              jitterSeconds: 0.4,
            });
            await sleep(350);
          }
        }

        const summaryText = t("batch.summaryRefresh", {
          success: candidates.length,
          skipped: 0,
          failed: 0,
        });
        setBatchProgress({
          action: "refresh",
          running: false,
          total: candidates.length,
          completed: candidates.length,
          phase: "done",
          summaryText,
          outcome: "success",
        });
        if (!isTrayWindow && pendingAutoClaimRef.current) {
          pendingAutoClaimRef.current = false;
          if (appSettingsRef.current.autoClaimDaily) {
            if (autoClaimTimerRef.current !== null) {
              window.clearTimeout(autoClaimTimerRef.current);
            }
            autoClaimTimerRef.current = window.setTimeout(() => {
              autoClaimTimerRef.current = null;
              void triggerAutoClaimAvailableRef.current();
            }, 250);
          }
        }
        return true;
      } finally {
        batchLaunchLockRef.current = false;
      }
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps -- 省略的均为 useRef/useState setter，引用恒定（见文件头说明）
    [appendLog, isTauriRuntime, isTrayWindow, showToast]
  );

  const claimDailyBatch = useCallback(
    async (targetIds?: string[], toolId?: ToolId, includeUnknown?: boolean) => {
      if (batchRunningRef.current || batchLaunchLockRef.current) {
        showToast(t("toast.accountBatchBusy"), "warning");
        return;
      }

      const candidates = selectClaimCandidates(accountsRef.current, adaptersRef.current, {
        targetIds,
        toolId,
        includeUnknown,
      });

      if (candidates.length === 0) {
        // 豆包等仅手动领取型工具不进自动领取队列，但「核实」是纯只读查额——
        // 用户点顶部「核实状态」时应直接帮他刷新额度核实今日状态，不能卡在兜底提示里。
        if (includeUnknown) {
          const manualUnknownIds = selectManualUnknownClaimIds(
            accountsRef.current,
            adaptersRef.current,
            {
              targetIds,
              toolId,
            }
          );
          if (manualUnknownIds.length > 0) {
            await refreshAccountQuotas(manualUnknownIds);
            return;
          }
        }
        const eligibleAll = accountsRef.current.filter((acc) => {
          if (targetIds && !targetIds.includes(acc.id)) return false;
          if (!targetIds && toolId && acc.toolId !== toolId) return false;
          const adapter = adaptersRef.current.find((ad) => ad.id === acc.toolId);
          return (
            acc.status === "active" &&
            acc.hasApiToken !== false &&
            Boolean(adapter?.capabilities.supportsDailyClaim)
          );
        });
        const alreadyClaimedCount = eligibleAll.filter(
          (acc) => getEffectiveClaimStatus(acc) === "claimed"
        ).length;
        const unknownCount = includeUnknown
          ? 0
          : eligibleAll.filter((acc) => {
              const r = getClaimReadiness(acc, adaptersRef.current);
              return r.batchEligible && r.state === "unknown";
            }).length;
        const missingTokenCount = accountsRef.current.filter((acc) => {
          if (targetIds && !targetIds.includes(acc.id)) return false;
          if (!targetIds && toolId && acc.toolId !== toolId) return false;
          const adapter = adaptersRef.current.find((ad) => ad.id === acc.toolId);
          return (
            acc.status === "active" &&
            acc.hasApiToken === false &&
            Boolean(adapter?.capabilities.supportsDailyClaim)
          );
        }).length;
        const missingSnapshotCount = accountsRef.current.filter((acc) => {
          if (targetIds && !targetIds.includes(acc.id)) return false;
          if (!targetIds && toolId && acc.toolId !== toolId) return false;
          const adapter = adaptersRef.current.find((ad) => ad.id === acc.toolId);
          return (
            acc.status === "active" &&
            acc.hasApiToken !== false &&
            Boolean(adapter?.capabilities.supportsDailyClaim) &&
            isAccountClaimBlockedByMissingSnapshot(acc, adaptersRef.current)
          );
        }).length;
        const manualOnlyCount = accountsRef.current.filter((acc) => {
          if (targetIds && !targetIds.includes(acc.id)) return false;
          if (!targetIds && toolId && acc.toolId !== toolId) return false;
          const adapter = adaptersRef.current.find((ad) => ad.id === acc.toolId);
          return (
            acc.status === "active" &&
            acc.hasApiToken !== false &&
            Boolean(adapter?.capabilities.supportsDailyClaim) &&
            isManualClaimOnlyTool(acc.toolId) &&
            getEffectiveClaimStatus(acc) === "available"
          );
        }).length;
        if (alreadyClaimedCount > 0 && missingTokenCount === 0 && unknownCount === 0 && missingSnapshotCount === 0) {
          showToast(t("toast.accountAllClaimed", { count: alreadyClaimedCount }), "success");
          return;
        }
        showToast(
          missingTokenCount > 0
            ? t("toast.accountClaimNeedAuth")
            : missingSnapshotCount > 0
              ? t("toast.accountClaimNeedSnapshot", { count: missingSnapshotCount })
              : manualOnlyCount > 0
                ? t("toast.accountClaimManualOnly", { count: manualOnlyCount })
                : unknownCount > 0
                  ? t("toast.accountClaimNeedVerify", { count: unknownCount })
                  : t("toast.accountClaimNoEligible"),
          missingTokenCount > 0 || missingSnapshotCount > 0 ? "warning" : "info"
        );
        return;
      }

      if (isTauriRuntime) {
        batchLaunchLockRef.current = true;
        setBatchProgress({
          action: "claim",
          running: true,
          total: candidates.length,
          completed: 0,
          currentLabel: candidates[0].label,
          phase: "checking",
        });
        try {
          await invoke("claim_daily_batch", {
            accountIds: candidates.map((c) => c.id),
          });
        } catch (err) {
          setBatchProgress(null);
          showToast(t("toast.accountClaimStartFailed", { err: localizeBackendError(String(err)) }), "error");
        } finally {
          batchLaunchLockRef.current = false;
        }
        return;
      }

      let claimedCount = 0;
      let skippedCount = 0;
      batchLaunchLockRef.current = true;
      try {

      setBatchProgress({
        action: "claim",
        running: true,
        total: candidates.length,
        completed: 0,
        currentLabel: candidates[0].label,
        phase: "checking",
      });

      for (let i = 0; i < candidates.length; i++) {
        const acc = candidates[i];
        setBatchProgress({
          action: "claim",
          running: true,
          total: candidates.length,
          completed: i,
          currentLabel: accountDisplayLabel(acc, t),
          phase: "checking",
        });
        await sleep(450);

        if (getEffectiveClaimStatus(acc) === "claimed") {
          skippedCount++;
          appendLog({
            accountId: acc.id,
            toolId: acc.toolId,
            actionType: "claim",
            resultStatus: "skipped",
            messageSanitized: t(
              "log.msg.claim.skippedAlreadyClaimed",
              { label: accountDisplayLabel(acc, t) },
              "zh-CN"
            ),
            messageKey: "log.msg.claim.skippedAlreadyClaimed",
            messageParams: JSON.stringify({ label: accountDisplayLabel(acc, t) }),
          });
        } else {
          setBatchProgress({
            action: "claim",
            running: true,
            total: candidates.length,
            completed: i,
            currentLabel: accountDisplayLabel(acc, t),
            phase: "claiming",
          });
          await sleep(550);
          claimedCount++;
          const now = new Date().toISOString();
          const bonus = 100;
          setAccounts((prev) =>
            prev.map((item) => {
              if (item.id !== acc.id || !item.latestQuota) return item;
              return {
                ...item,
                lastClaimedAt: now,
                updatedAt: now,
                latestQuota: {
                  ...item.latestQuota,
                  claimStatus: "claimed",
                  fetchedAt: now,
                  buckets: item.latestQuota.buckets.map((b, idx) =>
                    idx === 0
                      ? {
                          ...b,
                          total: b.total + bonus,
                          remaining: b.remaining + bonus,
                        }
                      : b
                  ),
                },
              };
            })
          );
          appendLog({
            accountId: acc.id,
            toolId: acc.toolId,
            actionType: "claim",
            resultStatus: "success",
            messageSanitized: t(
              "log.msg.claim.rewardGranted",
              {
                label: accountDisplayLabel(acc, t),
                uid: acc.uidMasked,
                amount: String(bonus),
                unit: t("log.unit.credits", undefined, "zh-CN"),
              },
              "zh-CN"
            ),
            messageKey: "log.msg.claim.rewardGranted",
            messageParams: JSON.stringify({
              label: accountDisplayLabel(acc, t),
              uid: acc.uidMasked,
              amount: String(bonus),
              unit: "credits",
            }),
          });
        }

        if (i < candidates.length - 1) {
          const jitterMs =
            jitterRangeMs[0] +
            Math.floor(Math.random() * Math.max(200, jitterRangeMs[1] - jitterRangeMs[0]));
          setBatchProgress({
            action: "claim",
            running: true,
            total: candidates.length,
            completed: i + 1,
            currentLabel: candidates[i + 1].label,
            phase: "jitter_wait",
            jitterSeconds: Number((jitterMs / 1000).toFixed(1)),
          });
          await sleep(Math.min(jitterMs, 1600));
        }
      }

      const summaryText = t("batch.summaryClaim", {
        claimed: claimedCount,
        skipped: skippedCount,
        failed: 0,
      });
      setBatchProgress({
        action: "claim",
        running: false,
        total: candidates.length,
        completed: candidates.length,
        phase: "done",
        summaryText,
        outcome: claimedCount === 0 && skippedCount > 0 ? "all-skipped" : "success",
      });
      } finally {
        batchLaunchLockRef.current = false;
      }
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps -- 省略的均为 useRef/useState setter，引用恒定（见文件头说明）
    [appendLog, isTauriRuntime, jitterRangeMs, refreshAccountQuotas, showToast]
  );

  const requestColdSwitch = useCallback(
    (account: AccountSummary) => {
      if (coldSwitchDoneTimerRef.current !== null) {
        window.clearTimeout(coldSwitchDoneTimerRef.current);
        coldSwitchDoneTimerRef.current = null;
      }
      coldSwitchSubmittingRef.current = false;
      const seq = ++coldSwitchDetectSeqRef.current;
      const initialRunning = clientStatusesRef.current[account.toolId]?.isRunning ?? true;
      setSwitchDialog({ account, phase: "confirm", isClientRunning: initialRunning });
      if (isTauriRuntime) {
        void invoke<ClientHostStatus>("detect_client_status", { toolId: account.toolId })
          .then((status) => {
            if (coldSwitchDetectSeqRef.current !== seq) return;
            setSwitchDialog((prev) =>
              prev.account && prev.account.id === account.id && prev.phase === "confirm"
                ? { ...prev, isClientRunning: status.isRunning }
                : prev
            );
          })
          .catch((err) => {
            if (coldSwitchDetectSeqRef.current !== seq) return;
            // 探测失败不能静默：保留「假设客户端在运行」的安全默认值，同时告知用户。
            showToast(t("toast.clientStatusDetectFailed", { err: localizeBackendError(String(err)) }), "warning");
          });
      }
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps -- 省略的均为 useRef/useState setter，引用恒定（见文件头说明）
    [isTauriRuntime, showToast]
  );

  const cancelColdSwitch = useCallback(() => {
    if (coldSwitchSubmittingRef.current) return;
    coldSwitchDetectSeqRef.current += 1;
    if (coldSwitchDoneTimerRef.current !== null) {
      window.clearTimeout(coldSwitchDoneTimerRef.current);
      coldSwitchDoneTimerRef.current = null;
    }
    setSwitchDialog({ account: null, phase: "confirm" });
  // eslint-disable-next-line react-hooks/exhaustive-deps -- 省略的均为 useRef/useState setter，引用恒定（见文件头说明）
  }, []);

  const confirmColdSwitch = useCallback(async () => {
    const currentSwitchDialog = switchDialogRef.current;
    const target = currentSwitchDialog.account;
    if (!target || coldSwitchSubmittingRef.current) return;
    coldSwitchSubmittingRef.current = true;
    coldSwitchDetectSeqRef.current += 1;

    if (isTauriRuntime) {
      setSwitchDialog({
        account: target,
        phase: currentSwitchDialog.isClientRunning === false ? "writing" : "closing",
        isClientRunning: currentSwitchDialog.isClientRunning,
      });
      try {
        const result = await invoke<SwitchDesktopAccountResult>("switch_desktop_account", {
          accountId: target.id,
          forceKill: true,
        });
        await syncFromBackend();
        void refreshClientStatuses([target.toolId]);
        coldSwitchSubmittingRef.current = false;
        setSwitchDialog((prev) => ({ ...prev, account: target, phase: "done" }));
        // 快照写入成功 ≠ 客户端已确认存活：两者分开播报，不一律报成功
        if (result && result.livenessConfirmed === false) {
          const note = result.note
            ? t("toast.accountNoteSuffix", { note: localizeBackendError(result.note) })
            : "";
          showToast(
            t("toast.accountSwitchedUnconfirmed", {
              label: accountDisplayLabel(target, t),
              note,
            }),
            "warning"
          );
        } else {
          showToast(t("toast.accountSwitched", { label: accountDisplayLabel(target, t) }), "success");
        }
        if (coldSwitchDoneTimerRef.current !== null) {
          window.clearTimeout(coldSwitchDoneTimerRef.current);
        }
        coldSwitchDoneTimerRef.current = window.setTimeout(() => {
          coldSwitchDoneTimerRef.current = null;
          setSwitchDialog({ account: null, phase: "confirm" });
        }, 650);
      } catch (err) {
        coldSwitchSubmittingRef.current = false;
        void refreshClientStatuses([target.toolId]);
        setSwitchDialog({ account: null, phase: "confirm" });
        showToast(t("toast.accountSwitchFailed", { err: localizeBackendError(String(err)) }), "error");
      }
      return;
    }

    try {
      setSwitchDialog((prev) => ({ ...prev, account: target, phase: "closing" }));
      await sleep(600);
      setSwitchDialog((prev) => ({ ...prev, account: target, phase: "writing" }));
      await sleep(550);
      setSwitchDialog((prev) => ({ ...prev, account: target, phase: "launching" }));
      await sleep(600);

      setAccounts((prev) =>
        prev.map((acc) =>
          acc.toolId === target.toolId
            ? { ...acc, isActiveOnClient: acc.id === target.id }
            : acc
        )
      );
      appendLog({
        accountId: target.id,
        toolId: target.toolId,
        actionType: "switch",
        resultStatus: "success",
        messageSanitized: t(
          "log.msg.switch.done",
          { label: accountDisplayLabel(target, t), uid: target.uidMasked },
          "zh-CN"
        ),
        messageKey: "log.msg.switch.done",
        messageParams: JSON.stringify({
          label: accountDisplayLabel(target, t),
          uid: target.uidMasked,
        }),
      });
      setSwitchDialog((prev) => ({ ...prev, account: target, phase: "done" }));
      if (coldSwitchDoneTimerRef.current !== null) {
        window.clearTimeout(coldSwitchDoneTimerRef.current);
      }
      coldSwitchDoneTimerRef.current = window.setTimeout(() => {
        coldSwitchDoneTimerRef.current = null;
        coldSwitchSubmittingRef.current = false;
        setSwitchDialog({ account: null, phase: "confirm" });
        showToast(t("toast.accountSwitched", { label: accountDisplayLabel(target, t) }), "success");
      }, 650);
    } catch (err) {
      coldSwitchSubmittingRef.current = false;
      setSwitchDialog({ account: null, phase: "confirm" });
      showToast(t("toast.accountSwitchFailed", { err: localizeBackendError(String(err)) }), "error");
    }
  // eslint-disable-next-line react-hooks/exhaustive-deps -- 省略的均为 useRef/useState setter，引用恒定（见文件头说明）
  }, [
    appendLog,
    isTauriRuntime,
    refreshClientStatuses,
    showToast,
    syncFromBackend,
  ]);

  const importAccount = useCallback(
    async (
      toolId: ToolId,
      label: string,
      method: AuthMethod,
      rawInput?: string,
      targetAccountId?: string,
      profileDir?: string,
      devicePlatform?: string
    ) => {
      const trimmedLabel = label.trim();
      const displayLabel =
        trimmedLabel || t("toast.accountNewLabel", { tool: toolId.toUpperCase() });

      if (isTauriRuntime) {
        const toolName = adaptersRef.current.find((a) => a.id === toolId)?.name ?? toolId;
        try {
          if (method === "local_import") {
            const imported = await invoke<AccountSummary>("import_local_account", {
              toolId,
              label: trimmedLabel,
              targetAccountId: targetAccountId ?? null,
              profileDir: profileDir ?? null,
              devicePlatform: devicePlatform ?? null,
            });
            await syncFromBackend();
            const device = imported.deviceIdMasked
              ? `${imported.deviceIdMasked}${imported.deviceType ? ` · ${imported.deviceType}` : ""}`
              : "";
            const devSuffix = device
              ? t("toast.accountDeviceSuffix", { device })
              : "";
            const importedLabel = accountDisplayLabel(imported, t);
            if (imported.hasApiToken === false) {
              showToast(
                t("toast.accountImportedSnapshot", {
                  label: importedLabel,
                  device: devSuffix,
                }),
                "warning"
              );
            } else if (targetAccountId) {
              showToast(
                t("toast.accountLinkedSnapshot", {
                  label: importedLabel,
                  device: devSuffix,
                }),
                "success"
              );
            } else {
              showToast(
                t("toast.accountImported", {
                  label: importedLabel,
                  device: devSuffix,
                }),
                "success"
              );
            }
            return;
          } else if (method === "token_paste") {
            await invoke<AccountSummary>("add_account_by_token", {
              toolId,
              label: trimmedLabel,
              rawInput: rawInput ?? "",
              targetAccountId: targetAccountId ?? null,
            });
          } else if (method === "webview_oauth") {
            await invoke("start_webview_oauth", {
              toolId,
              label: trimmedLabel,
              targetAccountId: targetAccountId ?? null,
            });
            showToast(t("toast.accountAuthWindowOpened", { tool: toolName }), "info");
            return;
          }
          await syncFromBackend();
          showToast(
            targetAccountId
              ? t("toast.accountCredentialsUpdated")
              : trimmedLabel
                ? t("toast.accountImported", { label: trimmedLabel, device: "" })
                : t("toast.accountImportedPlain"),
            "success"
          );
        } catch (err) {
          showToast(
            targetAccountId
              ? t("toast.accountLinkFailed", { err: localizeBackendError(String(err)) })
              : t("toast.accountImportFailed", { err: localizeBackendError(String(err)) }),
            "error"
          );
          throw err;
        }
        return;
      }

      const now = new Date().toISOString();
      if (targetAccountId) {
        const target = accountsRef.current.find((a) => a.id === targetAccountId);
        setAccounts((prev) =>
          prev.map((acc) =>
            acc.id === targetAccountId
              ? {
                  ...acc,
                  label: trimmedLabel || acc.label,
                  status: "active",
                  hasLocalSnapshot: true,
                  hasApiToken: true,
                  updatedAt: now,
                }
              : acc
          )
        );
        const logKey =
          method === "local_import"
            ? "log.msg.import.credentialUpdated"
            : method === "token_paste"
              ? "log.msg.import.manualCredential"
              : "log.msg.import.oauthCredentialUpdated";
        const logParams = {
          label:
            trimmedLabel ||
            (target ? accountDisplayLabel(target, t) : targetAccountId),
          uid: target?.uidMasked ?? "",
        };
        appendLog({
          accountId: targetAccountId,
          toolId,
          actionType: "import",
          resultStatus: "success",
          messageSanitized: t(logKey, logParams, "zh-CN"),
          messageKey: logKey,
          messageParams: JSON.stringify(logParams),
        });
        showToast(t("toast.accountCredentialsPatched"), "success");
        return;
      }

      const randHex = Math.random().toString(16).slice(2, 6);
      const id = `acc-${toolId}-${Date.now()}`;
      const supportsClaim =
        toolId === "trae_cn" ||
        toolId === "workbuddy" ||
        toolId === "workbuddy_ai" ||
        toolId === "qoder_cn" ||
        toolId === "minimax_code_cn" ||
        toolId === "lobsterai" ||
        toolId === "doubaowork";
      const isDualTrack = toolId === "qoder_cn" || toolId === "doubaowork";
      const newAcc: AccountSummary = {
        id,
        toolId,
        label: displayLabel,
        uidMasked: `${toolId.slice(0, 2)}_${randHex}****9f`,
        status: "active",
        isActiveOnClient: false,
        hasLocalSnapshot: method === "local_import" || !isDualTrack,
        hasApiToken: method !== "local_import" || !isDualTrack,
        latestQuota: {
          planName: "Free",
          claimStatus: supportsClaim ? "available" : "unsupported",
          fetchedAt: now,
          buckets: [
            {
              key: "default",
              label: supportsClaim
                ? t("quota.bucket.available")
                : t("quota.bucket.fastRequests"),
              used: 0,
              total: 500,
              remaining: 500,
              unit: supportsClaim ? "Credits" : t("quota.unit.times"),
            },
          ],
        },
        updatedAt: now,
      };
      setAccounts((prev) => [newAcc, ...prev]);
      const logKey =
        method === "local_import"
          ? "log.msg.import.fromLocal"
          : method === "token_paste"
            ? "log.msg.import.manualCredential"
            : "log.msg.import.oauthImported";
      const logParams = { label: accountDisplayLabel(newAcc, t), uid: newAcc.uidMasked };
      appendLog({
        accountId: id,
        toolId,
        actionType: "import",
        resultStatus: "success",
        messageSanitized: t(logKey, logParams, "zh-CN"),
        messageKey: logKey,
        messageParams: JSON.stringify(logParams),
      });
      showToast(t("toast.accountImported", { label: accountDisplayLabel(newAcc, t), device: "" }), "success");
    },
    [appendLog, isTauriRuntime, showToast, syncFromBackend]
  );

  const launchToolProfile = useCallback(
    async (toolId: ToolId, profileDir: string): Promise<string> => {
      if (!isTauriRuntime) {
        throw new Error(t("toast.accountPreviewNoIsolatedClient"));
      }
      return invoke<string>("launch_tool_profile", { toolId, profileDir });
    },
    [isTauriRuntime]
  );

  const pickFolder = useCallback(
    async (defaultPath?: string): Promise<string | null> => {
      if (!isTauriRuntime) return null;
      return invoke<string | null>("pick_folder", { defaultPath: defaultPath ?? null });
    },
    [isTauriRuntime]
  );

  const pickFile = useCallback(
    async (defaultPath?: string): Promise<string | null> => {
      if (!isTauriRuntime) return null;
      return invoke<string | null>("pick_file", { defaultPath: defaultPath ?? null });
    },
    [isTauriRuntime]
  );

  const inspectProfileDir = useCallback(
    async (toolId: ToolId, profileDir: string): Promise<ProfileInspectResult> => {
      if (!isTauriRuntime) {
        return { hasStorage: false, storagePath: "" };
      }
      return invoke<ProfileInspectResult>("inspect_profile_dir", { toolId, profileDir });
    },
    [isTauriRuntime]
  );

  const previewLocalAccount = useCallback(
    async (toolId: ToolId, accountId?: string) => {
      if (!isTauriRuntime) {
        throw new Error(t("toast.accountPreviewNoSession"));
      }
      return invoke<LocalAccountPreview>("preview_local_account", {
        toolId,
        accountId: accountId ?? null,
        profileDir: null,
      });
    },
    [isTauriRuntime]
  );

  const renameAccount = useCallback(
    async (accountId: string, label: string) => {
      const trimmed = label.trim();

      if (isTauriRuntime) {
        try {
          await invoke("rename_account", { accountId, label: trimmed });
          await syncFromBackend();
          showToast(
            trimmed
              ? t("toast.accountAliasSet", { alias: trimmed })
              : t("toast.accountAliasReset"),
            "success"
          );
        } catch (err) {
          showToast(t("toast.accountRenameFailed", { err: localizeBackendError(String(err)) }), "error");
        }
        return;
      }

      setAccounts((prev) =>
        prev.map((acc) => {
          if (acc.id !== accountId) return acc;
          const nextLabel = trimmed || acc.accountName || acc.label;
          return { ...acc, label: nextLabel, updatedAt: new Date().toISOString() };
        })
      );
      showToast(
        trimmed
          ? t("toast.accountAliasSet", { alias: trimmed })
          : t("toast.accountAliasReset"),
        "success"
      );
    },
    [isTauriRuntime, showToast, syncFromBackend]
  );

  const toggleAccountDisabled = useCallback(
    async (accountId: string) => {
      const target = accountsRef.current.find((a) => a.id === accountId);
      if (!target) return;
      const nextStatus = target.status === "disabled" ? "active" : "disabled";

      if (isTauriRuntime) {
        try {
          await invoke("update_account_status", { accountId, status: nextStatus });
          await syncFromBackend();
          showToast(
            nextStatus === "disabled"
              ? t("toast.accountDisabled", { label: accountDisplayLabel(target, t) })
              : t("toast.accountEnabled", { label: accountDisplayLabel(target, t) }),
            "info"
          );
        } catch (err) {
          showToast(t("toast.accountStatusUpdateFailed", { err: localizeBackendError(String(err)) }), "error");
        }
        return;
      }

      setAccounts((prev) =>
        prev.map((acc) => (acc.id === accountId ? { ...acc, status: nextStatus } : acc))
      );
      showToast(
        nextStatus === "disabled"
          ? t("toast.accountDisabled", { label: accountDisplayLabel(target, t) })
          : t("toast.accountEnabled", { label: accountDisplayLabel(target, t) }),
        "info"
      );
    },
    [isTauriRuntime, showToast, syncFromBackend]
  );

  /**
   * 批量停用/启用：逐项收集失败，整批结束后同步一次后端并弹汇总 toast。
   * 单条失败不再只写 console.warn，也不会被后续成功提示覆盖。
   */
  const toggleAccountsDisabled = useCallback(
    async (
      accountIds: string[],
      disabled: boolean
    ): Promise<{ success: number; failed: number }> => {
      if (accountIds.length === 0) return { success: 0, failed: 0 };
      const nextStatus = disabled ? "disabled" : "active";

      if (!isTauriRuntime) {
        const ids = new Set(accountIds);
        setAccounts((prev) =>
          prev.map((acc) => (ids.has(acc.id) ? { ...acc, status: nextStatus } : acc))
        );
        showToast(
          t(disabled ? "toast.accountBatchDisabled" : "toast.accountBatchEnabled", {
            count: accountIds.length,
          }),
          "info"
        );
        return { success: accountIds.length, failed: 0 };
      }

      let success = 0;
      let failed = 0;
      for (const accountId of accountIds) {
        try {
          await invoke("update_account_status", { accountId, status: nextStatus });
          success += 1;
        } catch {
          failed += 1;
        }
      }
      await syncFromBackend();
      if (failed === 0) {
        showToast(
          t(disabled ? "toast.accountBatchDisabled" : "toast.accountBatchEnabled", {
            count: success,
          }),
          "info"
        );
      } else {
        showToast(
          t("toast.accountBatchPartialFailed", { success, failed }),
          success === 0 ? "error" : "warning"
        );
      }
      return { success, failed };
    },
    [isTauriRuntime, showToast, syncFromBackend]
  );

  /**
   * 采集本机当前登录账号的会话快照，绑定到指定账号。
   *
   * 用于 Qoder：其 auth.v1.dat 为 Chromium Safe Storage 加密，无法由在线授权的
   * Token 生成可写入快照。用户需先在客户端里登录目标账号，再由本方法采集原始字节
   * ——apply_session 只做原样写回，因此无需解密即可实现切号。
   *
   * 后端会校验本机登录 uid 与目标账号一致，不一致直接拒绝。
   */
  /// 启动指定工具的官方客户端（不注入多开参数）。
  ///
  /// 用途：CodeArts 这类由客户端自行托管并轮换凭据的工具，凭据过期时
  /// 由用户一键拉起客户端完成刷新，Qwitch 不代刷（refresh token 一次性轮换，
  /// 双端刷新会互相作废）。
  const launchToolClient = useCallback(
    async (toolId: string) => {
      if (!isTauriRuntime) {
        showToast(t("toast.accountPreviewNoClient"), "info");
        return;
      }
      const toolName = adaptersRef.current.find((a) => a.id === toolId)?.name ?? toolId;
      try {
        await invoke<string>("launch_tool_client", { toolId });
        showToast(t("toast.accountClientLaunched", { tool: toolName }), "success");
        if (clientRefreshTimerRef.current !== null) {
          window.clearTimeout(clientRefreshTimerRef.current);
        }
        clientRefreshTimerRef.current = window.setTimeout(() => {
          clientRefreshTimerRef.current = null;
          void refreshClientStatuses();
        }, 1200);
      } catch (err) {
        showToast(t("toast.accountClientLaunchFailed", { tool: toolName, err: localizeBackendError(String(err)) }), "error");
      }
    },
    [isTauriRuntime, refreshClientStatuses, showToast]
  );

  const captureLocalSession = useCallback(
    async (accountId: string): Promise<boolean> => {
      const target = accountsRef.current.find((a) => a.id === accountId);
      if (!target) return false;

      if (!isTauriRuntime) {
        showToast(t("toast.accountPreviewNoSession"), "info");
        return false;
      }

      try {
        await invoke("capture_local_session", { accountId });
        await syncFromBackend();
        showToast(t("toast.accountSessionCaptured", { label: accountDisplayLabel(target, t) }), "success");
        return true;
      } catch (err) {
        showToast(t("toast.accountCaptureFailed", { err: localizeBackendError(String(err)) }), "error");
        return false;
      }
    },
    [isTauriRuntime, showToast, syncFromBackend]
  );

  const recoverAccount = useCallback(
    async (accountId: string) => {
      const target = accountsRef.current.find((a) => a.id === accountId);
      if (!target) return;

      if (isTauriRuntime) {
        const adapter = adaptersRef.current.find((a) => a.id === target.toolId);
        const canProbeQuota =
          target.hasApiToken !== false && adapter?.capabilities.supportsQuotaQuery === true;
        try {
          if (canProbeQuota) {
            // 仅查额探测；后端仅在查额成功时将 Expired/RiskPaused 恢复为 Active，失败保留原状态
            await invoke("refresh_account_quota", { accountId });
          } else {
            await invoke("update_account_status", { accountId, status: "active" });
          }
          await syncFromBackend();
          showToast(t("toast.accountRecovered", { label: accountDisplayLabel(target, t) }), "success");
        } catch (err) {
          await syncFromBackend();
          showToast(t("toast.accountRecoverFailed", { err: localizeBackendError(String(err)) }), "error");
        }
        return;
      }

      setAccounts((prev) =>
        prev.map((acc) => (acc.id === accountId ? { ...acc, status: "active" } : acc))
      );
      appendLog({
        accountId,
        toolId: target.toolId,
        actionType: "import",
        resultStatus: "success",
        messageSanitized: t(
          "log.msg.account.revalidated",
          { label: accountDisplayLabel(target, t) },
          "zh-CN"
        ),
        messageKey: "log.msg.account.revalidated",
        messageParams: JSON.stringify({ label: accountDisplayLabel(target, t) }),
      });
      showToast(t("toast.accountRecovered", { label: accountDisplayLabel(target, t) }), "success");
    },
    [appendLog, isTauriRuntime, showToast, syncFromBackend]
  );

  const deleteAccount = useCallback(
    async (accountId: string) => {
      const target = accountsRef.current.find((a) => a.id === accountId);
      if (!target) return;

      if (isTauriRuntime) {
        try {
          await invoke("delete_account", { accountId });
          await syncFromBackend();
          void refreshClientStatuses([target.toolId]);
          showToast(t("toast.accountDeleted", { label: accountDisplayLabel(target, t) }), "success");
        } catch (err) {
          showToast(t("toast.accountDeleteFailed", { err: localizeBackendError(String(err)) }), "error");
        }
        return;
      }

      setAccounts((prev) => prev.filter((acc) => acc.id !== accountId));
      void refreshClientStatuses([target.toolId]);
      appendLog({
        accountId,
        toolId: target.toolId,
        actionType: "import",
        resultStatus: "success",
        messageSanitized: t(
          "log.msg.import.accountDeleted",
          { label: accountDisplayLabel(target, t), uid: target.uidMasked },
          "zh-CN"
        ),
        messageKey: "log.msg.import.accountDeleted",
        messageParams: JSON.stringify({
          label: accountDisplayLabel(target, t),
          uid: target.uidMasked,
        }),
      });
      showToast(t("toast.accountDeleted", { label: accountDisplayLabel(target, t) }), "success");
    },
    [appendLog, isTauriRuntime, showToast, syncFromBackend, refreshClientStatuses]
  );


  const quitApp = useCallback(async () => {
    if (isTauriRuntime) {
      try {
        await invoke("quit_app");
      } catch (err) {
        showToast(localizeBackendError(String(err)), "error");
      }
      return;
    }
    showToast(t("toast.accountPreviewNoQuit"), "info");
  }, [isTauriRuntime, showToast]);

  const triggerAutoClaimAvailable = useCallback(async () => {
    if (isTrayWindow || batchRunningRef.current || batchLaunchLockRef.current) return;
    // 候选口径统一走 domain/selectors（与「一键领取」同源），避免两处各写一遍后分叉。
    const pickAvailableIds = (list: AccountSummary[]) =>
      selectAutoClaimCandidateIds(list, adaptersRef.current);

    if (isTauriRuntime) {
      batchLaunchLockRef.current = true;
      try {
        const latestAccounts = await invoke<AccountSummary[]>("list_accounts", { toolId: null });
        const availableIds = pickAvailableIds(latestAccounts);
        if (availableIds.length === 0) {
          // 没有可领账号就没有批量、也就没有进度事件与 10s 兜底定时器，
          // 必须当场放行，否则启动锁永久卡死（try 正常 return 不进 catch）。
          batchLaunchLockRef.current = false;
          return;
        }
        await invoke("claim_daily_batch", { accountIds: availableIds });
        // 后端批量已受理：锁保持到首条 batch-progress 事件到达再释放
        // （见 register("qwitch://batch-progress") 处）。若此刻立即释放，
        // 进度事件未回前的空窗内「一键领取」双守卫都放行，会与后台批量并发重入。
        // 兜底：后端队列忙时会拒绝且不发任何事件，10s 后强制放行防锁死。
        clearBatchLaunchLockTimer();
        batchLaunchLockTimerRef.current = window.setTimeout(() => {
          batchLaunchLockTimerRef.current = null;
          batchLaunchLockRef.current = false;
        }, 10_000);
      } catch {
        // background automation errors should not crash UI
        clearBatchLaunchLockTimer();
        batchLaunchLockRef.current = false;
      }
      return;
    }

    try {
      const availableIds = pickAvailableIds(accountsRef.current);
      if (availableIds.length === 0) return;
      await claimDailyBatch(availableIds);
    } catch {
      // background automation errors should not crash UI
    }
  }, [claimDailyBatch, clearBatchLaunchLockTimer, isTauriRuntime, isTrayWindow]);

  const refreshAllQuotasRef = useRef(refreshAllQuotas);
  refreshAllQuotasRef.current = refreshAllQuotas;
  const triggerAutoClaimAvailableRef = useRef(triggerAutoClaimAvailable);
  triggerAutoClaimAvailableRef.current = triggerAutoClaimAvailable;

  useEffect(() => {
    const timer = window.setInterval(() => {
      const nextDay = toCstDayKey(Date.now());
      if (nextDay !== cstDayKeyRef.current) {
        cstDayKeyRef.current = nextDay;
        setCstDayKey(nextDay);
        if (isTauriRuntime) {
          if (
            isTrayWindow &&
            typeof document !== "undefined" &&
            document.visibilityState === "hidden"
          ) {
            markTrayDirty();
          } else {
            void syncFromBackend();
          }
        }
      }
    }, 60_000);
    return () => window.clearInterval(timer);
  }, [isTauriRuntime, isTrayWindow, markTrayDirty, syncFromBackend]);

  useEffect(() => {
    if (isTrayWindow || isInitializing || startupAutoRunDoneRef.current) return;
    const timer = window.setTimeout(() => {
      if (startupAutoRunDoneRef.current) return;
      startupAutoRunDoneRef.current = true;
      const currentSettings = appSettingsRef.current;
      if (batchRunningRef.current || migrationFrozenRef.current) return;
      const hasRefreshable = accountsRef.current.some((a) => {
        if (a.status !== "active" || a.hasApiToken === false) return false;
        const ad = adaptersRef.current.find((item) => item.id === a.toolId);
        return ad?.capabilities.supportsQuotaQuery === true;
      });
      if (currentSettings.autoRefreshOnStartup && hasRefreshable) {
        pendingAutoClaimRef.current = Boolean(currentSettings.autoClaimDaily);
        void refreshAllQuotasRef.current().then((started) => {
          if (!started) {
            pendingAutoClaimRef.current = false;
          }
        });
      } else if (currentSettings.autoClaimDaily) {
        void triggerAutoClaimAvailableRef.current();
      }
    }, 700);
    return () => window.clearTimeout(timer);
  // eslint-disable-next-line react-hooks/exhaustive-deps -- 省略的均为 useRef/useState setter，引用恒定（见文件头说明）
  }, [isInitializing, isTrayWindow]);

  // 启动后静默检查一次 GitHub Releases；失败不打扰用户。
  //
  // **托盘窗口同样需要检查**：主窗口与托盘是两个独立 webview，各自持有自己的
  // `updateInfo` 状态，不会跨窗口共享。此前这里用 `isTrayWindow` 直接跳过，
  // 导致托盘的 `updateInfo` 恒为 null —— 更新条带永远不显示，用户只有在主窗口
  // 才能看到更新提示。
  //
  // 差异仅在提示方式：主窗口用 Toast 告知；托盘不加 Toast（避免高频弹出打扰），
  // 只让顶部条带自然出现。托盘窗口更早触发（1.5s vs 4s），因为它是高频入口。
  useEffect(() => {
    if (!isTauriRuntime || isInitializing || updateCheckDoneRef.current) return;
    const timer = window.setTimeout(() => {
      if (updateCheckDoneRef.current) return;
      updateCheckDoneRef.current = true;
      void checkAppUpdate({ silent: true }).then((info) => {
        if (info?.updateAvailable && !isTrayWindow) {
          showToast(
            t("toast.accountUpdateAvailable", { version: info.latestVersion }),
            "info"
          );
        }
      });
    }, isTrayWindow ? 1500 : 4000);
    return () => window.clearTimeout(timer);
  }, [checkAppUpdate, isInitializing, isTauriRuntime, isTrayWindow, showToast]);

  useEffect(() => {
    // Tauri 桌面端由 Rust AutoRefreshWorker 后台常驻接管，关闭/隐藏到托盘仍稳定执行；
    // 仅纯浏览器预览模式（!isTauriRuntime）保留前端定时器回退。
    if (isTauriRuntime || isTrayWindow || isInitializing) return;
    const mins = appSettings.autoRefreshIntervalMinutes ?? 0;
    if (mins <= 0) return;
    const intervalId = window.setInterval(() => {
      if (batchRunningRef.current || migrationFrozenRef.current) return;
      const hasRefreshable = accountsRef.current.some((a) => {
        if (a.status !== "active" || a.hasApiToken === false) return false;
        const ad = adaptersRef.current.find((item) => item.id === a.toolId);
        return ad?.capabilities.supportsQuotaQuery === true;
      });
      if (!hasRefreshable) return;
      pendingAutoClaimRef.current = Boolean(appSettingsRef.current.autoClaimDaily);
      void refreshAllQuotasRef.current().then((started) => {
        if (!started) {
          pendingAutoClaimRef.current = false;
        }
      });
    }, mins * 60_000);
    return () => window.clearInterval(intervalId);
  // eslint-disable-next-line react-hooks/exhaustive-deps -- 省略的均为 useRef/useState setter，引用恒定（见文件头说明）
  }, [appSettings.autoRefreshIntervalMinutes, isInitializing, isTauriRuntime, isTrayWindow]);


  /** 手动领取第二步：切到目标账号并拉起客户端（复用既有冷切内核）。 */
  const switchAccountForClaim = useCallback(
    async (accountId: string) => {
      if (!isTauriRuntime) {
        await sleep(800);
        return { switched: true, livenessConfirmed: true, note: null };
      }
      const result = await invoke<SwitchDesktopAccountResult>("switch_desktop_account", {
        accountId,
        forceKill: true,
      });
      await syncFromBackend();
      const target = accountsRef.current.find((a) => a.id === accountId);
      if (target) void refreshClientStatuses([target.toolId]);
      return result;
    },
    [isTauriRuntime, syncFromBackend, refreshClientStatuses]
  );

  /** 手动领取核验：静默刷新额度快照，返回最新签到状态（不弹 toast）。 */
  const verifyClaimStatus = useCallback(
    async (accountId: string) => {
      if (!isTauriRuntime) return "claimed" as const;
      const snapshot = await invoke<{ claimStatus: string }>("refresh_account_quota", {
        accountId,
      });
      // 只做定向的账号摘要增量刷新（1 次 IPC）：轮询每 5 秒一次，全量 syncFromBackend
      // 会拉 adapter/log/stats/settings 五路数据并整表重建，造成账号列表明显抖动。
      await refreshAccountSummaries([accountId]);
      return snapshot.claimStatus;
    },
    [isTauriRuntime, refreshAccountSummaries]
  );

  return {
    isInitializing,
    hasAccountSnapshot,
    adapters,
    accounts,
    clientStatuses,
    cstDayKey,
    refreshClientStatuses,
    reconcileActiveAccounts,
    refreshAccountQuota,
    refreshAccountQuotas,
    refreshAllQuotas,
    claimDailyBatch,
    switchAccountForClaim,
    verifyClaimStatus,
    requestColdSwitch,
    cancelColdSwitch,
    confirmColdSwitch,
    importAccount,
    launchToolProfile,
    pickFolder,
    pickFile,
    inspectProfileDir,
    previewLocalAccount,
    renameAccount,
    toggleAccountDisabled,
    toggleAccountsDisabled,
    recoverAccount,
    launchToolClient,
    captureLocalSession,
    deleteAccount,
    refreshAccounts: syncFromBackend,
    quitApp,
  };
}
