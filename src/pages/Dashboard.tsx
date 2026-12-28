import { useCallback, useDeferredValue, useEffect, useMemo, useRef, useState, lazy, memo, Suspense } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  ArrowRight,
  CheckCircle2,
  CircleAlert,
  KeyRound,
  Link2,
  Loader2,
  Moon,
  PanelLeftClose,
  PanelLeftOpen,
  Play,
  Plus,
  Power,
  Radio,
  RefreshCw,
  ScrollText,
  Settings,
  ShieldCheck,
  Sparkles,
  Sun,
  UserRound,
} from "lucide-react";
import { useFeedback, useLogs, useQwitch } from "../context/QwitchContext";
import { AccountDrawer } from "../components/ledger/AccountDrawer";
import { CommandPalette, type CommandItem } from "../components/CommandPalette";
import {
  formatQuotaNumber,
  sortLedgerAccounts,
  toQuotaView,
  type LedgerSortKey,
} from "../components/ledger/ledgerModel";
import { useI18n, type LocalePreference } from "../i18n";
import { localizeBackendError } from "../i18n/backendErrors";
import { localizedQuotaUnit } from "../domain/quotaText";
import { accountDisplayLabel } from "../domain/accountLabel";
import { formatLogMessage } from "../domain/logText";
import { BatchClaimBanner } from "../components/BatchClaimBanner";
import { ColdSwitchModal } from "../components/ColdSwitchModal";
import { OnboardingWizard } from "../components/onboarding/OnboardingWizard";
import { QuickstartChecklist } from "../components/onboarding/QuickstartChecklist";
import {
  isQuickstartDismissed,
  setQuickstartDismissed as persistQuickstartDismissed,
} from "../components/onboarding/quickstartState";
import {
  isOnboardingCompleted,
  markOnboardingCompleted,
  shouldAutoOpenOnboarding,
  shouldBackfillLegacyOnboarding,
} from "../components/onboarding/onboardingPresets";
import { ImportAccountModal } from "../components/ImportAccountModal";
import { ImportBackupModal } from "../components/backup/ImportBackupModal";
import type { ApplyBackupResult } from "../types/backup";
import { ConfirmDialog } from "../components/ui/ConfirmDialog";
import { useSlidingIndicator } from "../components/ui/useSlidingIndicator";
import { ToolBrandIcon } from "../components/ToolBrandIcon";
import { WindowsWindowControls } from "../components/WindowsWindowControls";
import { useUpdateActions } from "../context/useUpdateActions";
import {
  getPluginById,
  reloadPluginCatalog,
  useHasPluginCatalogSnapshot,
  usePluginCatalog,
} from "../domain/pluginCatalog";
import { getToolBrandMeta, getVisibleTools } from "../domain/toolRegistry";
import { resolveRunningState } from "../domain/clientStatus";
import {
  isAccountClaimable,
  isAccountNeedingAttention,
  isManualClaimOnlyTool,
  selectScopeAccounts,
  selectScopedStats,
  sortAccountsForFlatView,
  type AccountFilter,
} from "../domain/selectors";
import type {
  AccountSummary,
  ActionLogItem,
  AuthMethod,
  ExternalAdapterInfo,
  ToolId,
} from "../types/qwitch";
import { invoke } from "@tauri-apps/api/core";
import { formatRelativeSyncTime } from "../domain/time";
import { formatLogDayLabel } from "./dashboard/types";
import type {
  AllViewMode,
  ConfirmLogAction,
  LogActionFilter,
  LogResultFilter,
  NavSection,
} from "./dashboard/types";
import { LogsPanel, LogsToolbar } from "./dashboard/LogsView";
import { DashboardSidebar } from "./dashboard/DashboardSidebar";
import { AccountsToolbar } from "./dashboard/AccountsToolbar";
import { AccountsListView } from "./dashboard/AccountsListView";
import type { SettingsTabId } from "./dashboard/SettingsView";
import { isApiProviderToolId } from "../types/apiProvider";
import { PoolSimulationModal } from "../components/pool/PoolSimulationModal";
import { CockpitActionBanner } from "../components/cockpit/CockpitActionBanner";
import { ErrorBoundary } from "../components/ui/ErrorBoundary";
import { useViewScene } from "../components/ui/gsap";
import {
  usePoolActions,
  usePoolBindings,
  usePoolGateway,
  usePoolGatewayBusy,
  usePoolTraces,
  usePoolWorkspaceStatus,
} from "../context/usePoolPrototypeStore";
import { useClientStatusPolling } from "./dashboard/useClientStatusPolling";
import { useKeepAliveViews } from "./dashboard/useKeepAliveViews";
import type { TargetAgentId, TrayNavigateTarget } from "../types/pool";

// 四个重界面只在用户真正进入对应分区时才需要：静态引入会把它们全部打进首屏
// chunk（此前单 chunk 约 1.2MB）。拆成独立 chunk 后，首屏只解析「账号资产」。
// 外层再套一层 memo：分区切走后仍留在 DOM 里（保活），若不拦住父层重渲染，
// 每次搜索输入 / 批量进度 / 客户端轮询都会把隐藏的重界面整棵重渲一遍。
const LazySettingsView = memo(
  lazy(async () => ({ default: (await import("./dashboard/SettingsView")).SettingsView }))
);
const LazyAgentBindingsView = memo(
  lazy(async () => ({ default: (await import("./dashboard/AgentBindingsView")).AgentBindingsView }))
);
const LazyRoutingTraceView = memo(
  lazy(async () => ({ default: (await import("./dashboard/RoutingTraceView")).RoutingTraceView }))
);
const LazyApiAssetsView = memo(
  lazy(async () => ({ default: (await import("./dashboard/ApiAssetsView")).ApiAssetsView }))
);
const MemoAccountsListView = memo(AccountsListView);
const MemoLogsPanel = memo(LogsPanel);

/** 顶部批量进度条：独立订阅 batchProgress，避免高频进度刷新带动整页重渲。 */
function BatchProgressBar() {
  const { batchProgress } = useFeedback();
  if (!batchProgress?.running) return null;
  return (
    <div
      aria-hidden="true"
      className="pointer-events-none absolute inset-x-0 bottom-0 h-[2px] overflow-hidden bg-brand-500/10 dark:bg-brand-400/15"
    >
      {/* 进度条用 scaleX 而不是 width：
          width 过渡会逐帧触发布局重排，scaleX 只走合成层。 */}
      <div
        className="h-full w-full origin-left bg-brand-600/80 transition-transform duration-300 ease-out dark:bg-brand-400/85"
        style={{
          transform: `scaleX(${Math.max(
            0.04,
            batchProgress.total > 0
              ? Math.round((batchProgress.completed / batchProgress.total) * 100) / 100
              : 0,
          )})`,
        }}
      />
    </div>
  );
}

/** 惰性分区首次进入时的占位：只占住版面，避免切页瞬间出现空白闪跳。 */
function ViewLoadingFallback() {
  const { t } = useI18n();
  return (
    <div
      role="status"
      aria-busy="true"
      aria-label={t("common.loading")}
      className="flex min-h-[160px] w-full items-center justify-center gap-2 px-4 py-10 text-xs text-zinc-500 dark:text-zinc-400"
    >
      <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
      <span>{t("common.loading")}</span>
    </div>
  );
}

const VIEW_PREF_KEY = "qwitch.accounts.view";

/** 读取持久化的账号视图偏好；未知值回落到「分组」——按平台模块化展示是主视角。 */
export function readStoredAccountView(): AllViewMode {
  try {
    const raw = localStorage.getItem(VIEW_PREF_KEY);
    if (raw === "ledger" || raw === "grouped" || raw === "flat") return raw;
  } catch {
    /* 隐私模式或存储被禁用时静默回落 */
  }
  return "grouped";
}

export function writeStoredAccountView(view: AllViewMode): void {
  try {
    localStorage.setItem(VIEW_PREF_KEY, view);
  } catch {
    /* 同上 */
  }
}

const SIDEBAR_COLLAPSED_KEY = "qwitch.sidebar.collapsed";

export function readStoredSidebarCollapsed(): boolean {
  try {
    return localStorage.getItem(SIDEBAR_COLLAPSED_KEY) === "1";
  } catch {
    return false;
  }
}

export function writeStoredSidebarCollapsed(collapsed: boolean): void {
  try {
    localStorage.setItem(SIDEBAR_COLLAPSED_KEY, collapsed ? "1" : "0");
  } catch {
    /* 同上 */
  }
}

/** 启动期快照读取失败后的自动重试间隔（依次重试，全部失败后放弃本次自动引导判定）。 */
const ONBOARDING_SNAPSHOT_RETRY_DELAYS_MS = [250, 900];

export function Dashboard({
  externalNavTarget = null,
}: {
  externalNavTarget?: TrayNavigateTarget | null;
} = {}) {
  const { t, resolvedLocale } = useI18n();
  const {
    isInitializing,
    hasAccountSnapshot,
    hasApiProviderSnapshot,
    refreshAccounts,
    refreshApiProviders,
    isTauriRuntime,
    accounts,
    apiProviders = [],
    adapters,
    refreshAllQuotas,
    claimDailyBatch,
    appSettings,
    saveAppSettings,
    customClientPaths,
    clientStatuses,
    resetSettingsDrafts,
    refreshClientStatuses,
    launchToolClient,
    cstDayKey,
    theme,
    toggleTheme,
    quitApp,
  } = useQwitch();
  const { logs, logScope, logStats } = useLogs();
  const { batchProgress, updateInfo, showToast } = useFeedback();

  // 更新动作统一走 hook（安装 / 打开下载页），避免三处入口各自实现导致分叉
  const {
    installing: updateInstalling,
    runPrimaryAction: runUpdatePrimaryAction,
    primaryLabel: updatePrimaryLabel,
  } = useUpdateActions();
  const hasUpdate = Boolean(updateInfo?.updateAvailable);

  const { gateway } = usePoolGateway();
  const { gatewayBusy } = usePoolGatewayBusy();
  const { agentBindings } = usePoolBindings();
  const { isWorkspaceReady, hasWorkspaceSnapshot } = usePoolWorkspaceStatus();
  const { traces } = usePoolTraces();
  const { refreshWorkspace, toggleGateway, ensureUpstreamModels } = usePoolActions();
  // 订阅插件目录：启停/排序变化后工具列表与引导判定立即重算，而不是等适配器重新拉取。
  const pluginCatalog = usePluginCatalog();
  const hasPluginCatalog = useHasPluginCatalogSnapshot();

  const mainScrollRef = useRef<HTMLElement | null>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const [nav, setNav] = useState<NavSection>("all");
  const prevNavRef = useRef<NavSection>(nav);
  const ensuredAgentsRef = useRef(false);
  const [updateBannerDismissed, setUpdateBannerDismissed] = useState(false);
  const [migrationFrozen, setMigrationFrozen] = useState(false);
  const [confirmQuitOpen, setConfirmQuitOpen] = useState(false);
  const [simModalOpen, setSimModalOpen] = useState(false);
  const [importBackupOpen, setImportBackupOpen] = useState(false);
  const backupRestoredRef = useRef(false);
  const [onboardingOpen, setOnboardingOpen] = useState(false);
  const [quickstartDismissed, setQuickstartDismissed] = useState(() =>
    isQuickstartDismissed()
  );
  const [quickstartForcedOpen, setQuickstartForcedOpen] = useState(false);
  const [capsuleEnabling, setCapsuleEnabling] = useState(false);
  const quickstartAutoDismissedRef = useRef(false);
  const [onboardingResolved, setOnboardingResolved] = useState(
    () => !isTauriRuntime || isOnboardingCompleted()
  );
  const [onboardingExiting, setOnboardingExiting] = useState(false);
  const [workspaceRevealing, setWorkspaceRevealing] = useState(false);
  const onboardingCheckedRef = useRef(false);
  const onboardingExitTimerRef = useRef<number | null>(null);
  const workspaceRevealTimerRef = useRef<number | null>(null);
  const onboardingRetryTimerRef = useRef<number | null>(null);
  const [onboardingAttempt, setOnboardingAttempt] = useState(0);
  const onboardingSnapshotFlagsRef = useRef({
    hasAccountSnapshot,
    hasApiProviderSnapshot,
    hasWorkspaceSnapshot,
  });
  onboardingSnapshotFlagsRef.current = {
    hasAccountSnapshot,
    hasApiProviderSnapshot,
    hasWorkspaceSnapshot,
  };
  useEffect(() => {
    return () => {
      if (onboardingExitTimerRef.current !== null) {
        window.clearTimeout(onboardingExitTimerRef.current);
      }
      if (workspaceRevealTimerRef.current !== null) {
        window.clearTimeout(workspaceRevealTimerRef.current);
      }
      if (onboardingRetryTimerRef.current !== null) {
        window.clearTimeout(onboardingRetryTimerRef.current);
        onboardingRetryTimerRef.current = null;
      }
    };
  }, []);

  const handleOpenOnboarding = useCallback(() => {
    if (onboardingExitTimerRef.current !== null) {
      window.clearTimeout(onboardingExitTimerRef.current);
      onboardingExitTimerRef.current = null;
    }
    if (workspaceRevealTimerRef.current !== null) {
      window.clearTimeout(workspaceRevealTimerRef.current);
      workspaceRevealTimerRef.current = null;
    }
    setOnboardingExiting(false);
    setWorkspaceRevealing(false);
    setOnboardingOpen(true);
  }, []);

  const handleCloseOnboarding = useCallback(() => {
    if (onboardingExitTimerRef.current !== null) {
      window.clearTimeout(onboardingExitTimerRef.current);
    }
    if (workspaceRevealTimerRef.current !== null) {
      window.clearTimeout(workspaceRevealTimerRef.current);
    }
    setOnboardingExiting(true);
    setWorkspaceRevealing(true);
    // 引导页退场动画 240ms（见 index.css 的 --animate-onboarding-exit）。
    // 动画结束后才挂载工作台，避免两套重界面在同一帧里同时绘制。
    onboardingExitTimerRef.current = window.setTimeout(() => {
      setOnboardingOpen(false);
      setOnboardingExiting(false);
      onboardingExitTimerRef.current = null;
    }, 240);
    // 工作台在 240ms 时挂载，其入场动画 400ms、地平线辉光 720ms，
    // 因此这里等 240 + 740ms 再撤掉辉光层。
    workspaceRevealTimerRef.current = window.setTimeout(() => {
      setWorkspaceRevealing(false);
      workspaceRevealTimerRef.current = null;
    }, 980);
  }, []);

  useEffect(() => {
    if (isInitializing || !isWorkspaceReady || onboardingCheckedRef.current) return;

    const hasCatalog = !isTauriRuntime || hasPluginCatalog;
    const reliable =
      hasAccountSnapshot && hasApiProviderSnapshot && hasWorkspaceSnapshot && hasCatalog;
    if (!reliable) {
      // 读取失败时的空集合不能当作「新用户」判定依据，更不能据此写入完成标记。
      // 启动期在短窗口内自动重试缺失的快照，期间保持空白等待，避免工作台闪一下再被向导打断。
      if (onboardingAttempt < ONBOARDING_SNAPSHOT_RETRY_DELAYS_MS.length) {
        if (onboardingRetryTimerRef.current !== null) return;
        const delay = ONBOARDING_SNAPSHOT_RETRY_DELAYS_MS[onboardingAttempt];
        onboardingRetryTimerRef.current = window.setTimeout(() => {
          onboardingRetryTimerRef.current = null;
          const flags = onboardingSnapshotFlagsRef.current;
          const tasks: Array<Promise<unknown>> = [];
          if (!flags.hasAccountSnapshot) tasks.push(refreshAccounts());
          if (!flags.hasApiProviderSnapshot) tasks.push(refreshApiProviders());
          if (!flags.hasWorkspaceSnapshot) tasks.push(refreshWorkspace());
          if (!hasCatalog) tasks.push(reloadPluginCatalog());
          void Promise.allSettled(tasks).then(() => {
            setOnboardingAttempt((n) => n + 1);
          });
        }, delay);
        return;
      }
      // 重试耗尽：放行工作区，本次会话不再自动弹引导，也不写完成标记。
      onboardingCheckedRef.current = true;
      setOnboardingResolved(true);
      return;
    }

    if (onboardingRetryTimerRef.current !== null) {
      window.clearTimeout(onboardingRetryTimerRef.current);
      onboardingRetryTimerRef.current = null;
    }
    onboardingCheckedRef.current = true;
    const hasAccounts = accounts.length > 0 || apiProviders.length > 0;
    const hasBoundAgents = agentBindings.some((b) => b.status !== "unbound");
    // 插件已有用户自定义状态（移除/停用内置插件或安装过外部插件）也视为存量用户；
    // 全新安装时内置插件默认全部 added/enabled，不会命中。
    const hasConfiguredPlugins = pluginCatalog.some(
      (p) => p.source === "external" || p.added === false || p.enabled === false
    );
    if (
      shouldAutoOpenOnboarding({
        hasAccounts: hasAccounts || hasConfiguredPlugins,
        hasBoundAgents,
      })
    ) {
      setOnboardingOpen(true);
    } else if (
      (hasAccounts || hasBoundAgents || hasConfiguredPlugins) &&
      !isOnboardingCompleted() &&
      shouldBackfillLegacyOnboarding()
    ) {
      // 引导功能引入前就有数据的老用户：补写基线完成标记，避免下次启动再等待 workspace 判定。
      // 未来升级引导版本时不静默打标，让新引导能对存量用户展示。
      markOnboardingCompleted();
    }
    setOnboardingResolved(true);
  }, [
    isInitializing,
    isWorkspaceReady,
    hasAccountSnapshot,
    hasApiProviderSnapshot,
    hasWorkspaceSnapshot,
    hasPluginCatalog,
    isTauriRuntime,
    onboardingAttempt,
    accounts.length,
    apiProviders.length,
    agentBindings,
    pluginCatalog,
    refreshAccounts,
    refreshApiProviders,
    refreshWorkspace,
  ]);

  const detectedAgentIds = useMemo(
    () => new Set(agentBindings.filter((b) => b.installed).map((b) => b.agentId)),
    [agentBindings]
  );
  const [apiCreateSeq, setApiCreateSeq] = useState(0);
  const handleApiCreateConsumed = useCallback(() => setApiCreateSeq(0), []);
  const [simDefaultPoolId, setSimDefaultPoolId] = useState<string | undefined>(undefined);
  const [simDefaultModelId, setSimDefaultModelId] = useState<string | undefined>(undefined);
  const [highlightAgentId, setHighlightAgentId] = useState<TargetAgentId | null>(null);
  const [importOpen, setImportOpen] = useState(false);
  const [settingsInitialTab, setSettingsInitialTab] = useState<SettingsTabId | undefined>(undefined);
  const [importDefaultMethod, setImportDefaultMethod] = useState<AuthMethod | undefined>(undefined);
  const [importPresetTool, setImportPresetTool] = useState<ToolId | undefined>(undefined);
  const [bindTargetAccount, setBindTargetAccount] = useState<AccountSummary | null>(null);
  const [launchingToolId, setLaunchingToolId] = useState<string | null>(null);
  const handleLaunchToolClient = useCallback(
    async (toolId: ToolId) => {
      if (launchingToolId) return;
      setLaunchingToolId(toolId);
      try {
        await launchToolClient(toolId);
      } finally {
        setLaunchingToolId(null);
      }
    },
    [launchToolClient, launchingToolId]
  );
  const [pathDrafts, setPathDrafts] = useState<Record<string, string>>({});
  const [pathDraftsDirty, setPathDraftsDirty] = useState(false);
  const [externalPlugins, setExternalPlugins] = useState<ExternalAdapterInfo[]>([]);
  const [trustedDraft, setTrustedDraft] = useState<string[]>([]);

  useEffect(() => {
    if (!externalNavTarget) return;
    if (externalNavTarget.settingsTab) {
      setSettingsInitialTab(externalNavTarget.settingsTab);
    }
    if (externalNavTarget.nav) {
      setNav(externalNavTarget.nav);
    }
    setHighlightAgentId(externalNavTarget.agentId ?? null);
  }, [externalNavTarget]);

  // 首次进入 Agent 调度页时补一次 TTL 感知的模型探测：
  // 该页是「模型目录」的主要消费场景，若此时缓存已过期，用户会看到不完整的模型列表。
  useEffect(() => {
    if (nav !== "agents" || ensuredAgentsRef.current) return;
    ensuredAgentsRef.current = true;
    void ensureUpstreamModels();
  }, [ensureUpstreamModels, nav]);

  useEffect(() => {
    if (!isTauriRuntime) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    void (async () => {
      try {
        const [{ invoke }, { listen }] = await Promise.all([
          import("@tauri-apps/api/core"),
          import("@tauri-apps/api/event"),
        ]);
        const frozen = await invoke<boolean>("get_migration_freeze_status");
        if (disposed) return;
        setMigrationFrozen(Boolean(frozen));
        const fn = await listen<boolean>("qwitch://migration-freeze-changed", (ev) => {
          if (disposed) return;
          setMigrationFrozen(Boolean(ev.payload));
        });
        // 卸载早于 listen resolve 时，监听器已注册但 cleanup 拿不到句柄——立即补拆
        if (disposed) fn();
        else unlisten = fn;
      } catch {
        // ignore in non-tauri test environments
      }
    })();
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [isTauriRuntime]);

  useEffect(() => {
    if (!isTauriRuntime) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    void (async () => {
      try {
        const { listen } = await import("@tauri-apps/api/event");
        const fn = await listen<TrayNavigateTarget>("qwitch://navigate", (event) => {
          if (disposed) return;
          const payload = event.payload;
          if (payload?.settingsTab) {
            setSettingsInitialTab(payload.settingsTab);
          }
          if (payload?.nav) {
            setNav(payload.nav);
          }
          setHighlightAgentId(payload?.agentId ?? null);
        });
        if (disposed) fn();
        else unlisten = fn;
      } catch {
        /* ignore event listen errors outside full Tauri runtime */
      }
    })();
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [isTauriRuntime]);

  const reloadExternalPlugins = useCallback(async () => {
    if (!isTauriRuntime) return;
    try {
      const list = await invoke<ExternalAdapterInfo[]>("list_external_adapters");
      setExternalPlugins(list);
      setTrustedDraft(list.filter((p) => p.trusted).map((p) => p.id));
    } catch (err) {
      showToast(
        t("toast.externalPluginsLoadFailed", {
          err: localizeBackendError(err instanceof Error ? err.message : String(err)),
        }),
        "error"
      );
    }
  }, [isTauriRuntime, showToast, t]);

  useEffect(() => {
    const prev = prevNavRef.current;
    prevNavRef.current = nav;
    if (prev === "settings" && nav !== "settings") {
      resetSettingsDrafts();
      setPathDraftsDirty(false);
      setPathDrafts(customClientPaths);
      setTrustedDraft(externalPlugins.filter((p) => p.trusted).map((p) => p.id));
    }
  }, [customClientPaths, externalPlugins, nav, resetSettingsDrafts]);

  useEffect(() => {
    if (nav !== "settings" || !isTauriRuntime) return;
    void reloadExternalPlugins();
  }, [nav, isTauriRuntime, reloadExternalPlugins]);
  const [searchQuery, setSearchQuery] = useState("");
  const [statusFilter, setStatusFilter] = useState<AccountFilter>("all");
  const [viewMode, setViewMode] = useState<AllViewMode>(() => readStoredAccountView());
  const shownViewMode = nav === "all" || viewMode === "ledger" ? viewMode : "flat";
  const viewModeGroupRef = useRef<HTMLDivElement>(null);
  const viewModeIndicator = useSlidingIndicator(
    viewModeGroupRef,
    shownViewMode,
    `${nav}:${resolvedLocale}`
  );
  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(() =>
    readStoredSidebarCollapsed()
  );
  const [ledgerSort, setLedgerSort] = useState<LedgerSortKey>("risk");
  const [selectedAccountIds, setSelectedAccountIds] = useState<Set<string>>(() => new Set());
  const [detailAccountId, setDetailAccountId] = useState<string | null>(null);
  // 「需手动领取」跳转定位：短暂高亮目标卡片/行
  const [focusAccountId, setFocusAccountId] = useState<string | null>(null);
  const focusAccountTimerRef = useRef<number | null>(null);
  const focusScrollTimerRef = useRef<number | null>(null);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const detailReturnFocusRef = useRef<HTMLElement | null>(null);
  const [logActionFilter, setLogActionFilter] = useState<LogActionFilter>("all");
  const [logResultFilter, setLogResultFilter] = useState<LogResultFilter>("all");
  const [logToolFilter, setLogToolFilter] = useState<string>("all");
  const [logSearch, setLogSearch] = useState("");
  const [selectedLogIds, setSelectedLogIds] = useState<number[]>([]);

  const [confirmLogAction, setConfirmLogAction] = useState<ConfirmLogAction | null>(null);

  // 移除（added=false）的插件不再出现在订阅资产页；停用仍保留账号展示。
  const installedAccounts = useMemo(() => {
    void pluginCatalog;
    return accounts.filter((acc) => {
      const plugin = getPluginById(acc.toolId);
      return !plugin || plugin.added !== false;
    });
  }, [accounts, pluginCatalog]);
  const visibleAgentBindings = useMemo(() => {
    void pluginCatalog;
    return agentBindings.filter((binding) => {
      const plugin = getPluginById(binding.agentId);
      return !plugin || (plugin.added !== false && plugin.enabled !== false);
    });
  }, [agentBindings, pluginCatalog]);
  const visibleTools = useMemo(() => {
    void pluginCatalog;
    return getVisibleTools(adapters, resolvedLocale);
  }, [adapters, resolvedLocale, pluginCatalog]);
  const accountCountByTool = useMemo(() => {
    const m = new Map<string, number>();
    for (const acc of installedAccounts) m.set(acc.toolId, (m.get(acc.toolId) ?? 0) + 1);
    return m;
  }, [installedAccounts]);
  const orderedVisibleTools = useMemo(() => {
    const populated = visibleTools.filter((t) => (accountCountByTool.get(t.id) ?? 0) > 0);
    const empty = visibleTools.filter((t) => (accountCountByTool.get(t.id) ?? 0) === 0);
    return [...populated, ...empty];
  }, [visibleTools, accountCountByTool]);

  const subscriptionAccounts = useMemo(
    () => installedAccounts.filter((a) => !isApiProviderToolId(a.toolId)),
    [installedAccounts]
  );

  const apiKeyCount = useMemo(
    () => accounts.filter((a) => isApiProviderToolId(a.toolId)).length,
    [accounts]
  );

  // 侧栏只列「已有账号」的工具：0 账号的工具不占导航位（走「导入账号」入口），
  // 但空库时仍完整展示，避免新用户看到一个没有内容的侧栏。
  //
  // 首次装载未完成时一律不列：adapters 和 accounts 是两次独立 IPC，适配器先到、
  // 账号后到，旧逻辑会先铺满 7 个工具再「闪」一下收缩成实际导入的那几个。
  const sidebarTools = useMemo(() => {
    if (isInitializing) return [];
    return orderedVisibleTools.filter(
      (t) => (accountCountByTool.get(t.id) ?? 0) > 0 || subscriptionAccounts.length === 0
    );
  }, [isInitializing, orderedVisibleTools, accountCountByTool, subscriptionAccounts.length]);

  const isApiAssetsSection = nav === "api_assets" || isApiProviderToolId(nav);
  const selectedApiProviderId = isApiProviderToolId(nav) ? nav : null;

  const activeToolFilter: ToolId | undefined =
    nav !== "all" &&
    nav !== "api_assets" &&
    nav !== "pools" &&
    nav !== "agents" &&
    nav !== "routing" &&
    nav !== "logs" &&
    nav !== "settings" &&
    !isApiProviderToolId(nav)
      ? nav
      : undefined;

  useEffect(() => {
    // 用户正在编辑时，后台同步不得覆盖未保存的路径草稿
    if (!pathDraftsDirty) {
      setPathDrafts(customClientPaths);
    }
  }, [customClientPaths, pathDraftsDirty]);

  const lastClientProbeAtRef = useRef(0);

  const probeClientsThrottled = useCallback(
    (force = false) => {
      const now = Date.now();
      if (!force && now - lastClientProbeAtRef.current < 5_000) return;
      lastClientProbeAtRef.current = now;
      void refreshClientStatuses();
    },
    [refreshClientStatuses]
  );

  useEffect(() => {
    probeClientsThrottled(true);
  }, [probeClientsThrottled]);

  useEffect(() => {
    const onFocus = () => probeClientsThrottled();
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [probeClientsThrottled]);

  useEffect(() => {
    if (nav === "settings") {
      probeClientsThrottled(true);
    }
  }, [nav, probeClientsThrottled]);

  // 客户端启停轮询：此前只在挂载 / 窗口重新聚焦 / 进入设置页时探测，
  // 用户在 Qwitch 里关掉某个客户端（或客户端自己退出）后，界面会一直停在
  // 「桌面端运行中」。这里补一条低频轮询，仅在页面可见时执行。
  useClientStatusPolling(isTauriRuntime, probeClientsThrottled);

  const isAccountSection =
    nav !== "pools" &&
    nav !== "agents" &&
    nav !== "routing" &&
    nav !== "logs" &&
    nav !== "settings" &&
    !isApiAssetsSection;

  // 主视图切换编排：与 6 个惰性保活分区共用同一标识，
  // 切走只隐藏、不卸载，切回瞬切并恢复各自滚动位置。
  const viewKey = isAccountSection
    ? "accounts"
    : isApiAssetsSection
      ? "api_assets"
      : nav === "pools"
        ? "agents"
        : nav;
  const { isPaneMounted } = useKeepAliveViews(viewKey, mainScrollRef, !onboardingOpen);
  const logsPaneMounted = isPaneMounted("logs");

  const scopeAccounts = useMemo(
    () => (isAccountSection ? selectScopeAccounts(installedAccounts, activeToolFilter) : []),
    [installedAccounts, activeToolFilter, isAccountSection]
  );

  const scopedStats = useMemo(() => {
    void cstDayKey;
    void pluginCatalog;
    return selectScopedStats(scopeAccounts, adapters, clientStatuses, activeToolFilter);
  }, [scopeAccounts, adapters, clientStatuses, activeToolFilter, cstDayKey, pluginCatalog]);

  const filteredAccounts = useMemo(() => {
    void cstDayKey;
    const q = searchQuery.trim().toLowerCase();
    return scopeAccounts.filter((acc) => {
      if (statusFilter === "active_client" && !acc.isActiveOnClient) return false;
      if (statusFilter === "claimable" && !isAccountClaimable(acc, adapters)) {
        return false;
      }
      if (statusFilter === "attention" && !isAccountNeedingAttention(acc, adapters)) {
        return false;
      }
      if (!q) return true;
      const haystack = [
        acc.label,
        acc.accountName ?? "",
        acc.uidMasked,
        acc.emailMasked ?? "",
        localizeBackendError(acc.latestQuota?.planName ?? ""),
        getToolBrandMeta(acc.toolId, adapters).name,
      ]
        .join(" ")
        .toLowerCase();
      return haystack.includes(q);
    });
  }, [scopeAccounts, searchQuery, statusFilter, adapters, cstDayKey]);

  // 平铺视图排序：待处理 → 可领取 → 挂载中 → 其余；层内按工具顺序，
  // 与分组视图共享插件 `order`，避免切换视图时卡片位置全变。
  const sortedFlatAccounts = useMemo(() => {
    void pluginCatalog;
    return sortAccountsForFlatView(filteredAccounts, adapters);
  }, [filteredAccounts, adapters, pluginCatalog]);

  const groupedModules = useMemo(() => {
    const isFiltering = Boolean(searchQuery.trim()) || statusFilter !== "all";
    const knownToolIds = new Set<string>(visibleTools.map((t) => t.id));
    const extraToolIds = Array.from(
      new Set(filteredAccounts.map((a) => a.toolId).filter((id) => !knownToolIds.has(id)))
    );

    const list = [
      ...visibleTools.map((t) => ({ id: t.id, name: t.name })),
      ...extraToolIds.map((id) => ({ id, name: getToolBrandMeta(id, adapters).name })),
    ];

    return list
      .map((tool) => {
        const toolAccounts = filteredAccounts.filter((a) => a.toolId === tool.id);
        const activeAccount = toolAccounts.find((a) => a.isActiveOnClient);
        return {
          ...tool,
          accounts: toolAccounts,
          activeAccount,
          isRunning: Boolean(clientStatuses[tool.id]?.isRunning),
          runningState: resolveRunningState(clientStatuses[tool.id]),
        };
      })
      .filter((group) =>
        isFiltering
          ? group.accounts.length > 0
          : group.accounts.length > 0 || installedAccounts.length === 0
      );
  }, [filteredAccounts, searchQuery, statusFilter, clientStatuses, installedAccounts.length, visibleTools, adapters]);

  useEffect(() => {
    setStatusFilter("all");
    setSearchQuery("");
  }, [nav]);

  // 视图偏好落盘：下次启动保持用户上次选择的排布
  useEffect(() => {
    writeStoredAccountView(viewMode);
  }, [viewMode]);

  useEffect(() => {
    writeStoredSidebarCollapsed(sidebarCollapsed);
  }, [sidebarCollapsed]);

  // 抽屉只持有 id；账号消失（删除/切作用域）时自动收起
  useEffect(() => {
    if (!detailAccountId) return;
    if (!accounts.some((a) => a.id === detailAccountId)) setDetailAccountId(null);
  }, [accounts, detailAccountId]);

  useEffect(() => {
    setDetailAccountId(null);
  }, [nav]);

  const detailAccount = useMemo(
    () => (detailAccountId ? accounts.find((a) => a.id === detailAccountId) ?? null : null),
    [accounts, detailAccountId]
  );

  // 选中集合按 id 保存，但账号被删除后必须剪掉，否则批量条会统计到幽灵账号
  useEffect(() => {
    setSelectedAccountIds((prev) => {
      if (prev.size === 0) return prev;
      const alive = new Set(accounts.map((a) => a.id));
      const next = new Set([...prev].filter((id) => alive.has(id)));
      return next.size === prev.size ? prev : next;
    });
  }, [accounts]);

  const prevLogScopeRef = useRef(logScope);
  useEffect(() => {
    setSelectedLogIds([]);
    setConfirmLogAction(null);
    if (prevLogScopeRef.current !== logScope) {
      prevLogScopeRef.current = logScope;
      if (nav === "logs") {
        mainScrollRef.current?.scrollTo({ top: 0 });
      }
    }
  }, [logScope, nav]);

  const deferredLogSearch = useDeferredValue(logSearch);
  const filteredLogs = useMemo(() => {
    // 日志分区保活：切走后仍保留过滤结果，避免隐藏的 LogsPanel 被清空后切回重算。
    if (!logsPaneMounted) return [];
    const q = deferredLogSearch.trim().toLowerCase();
    return logs.filter((log) => {
      if (logToolFilter !== "all" && log.toolId !== logToolFilter) return false;
      if (logActionFilter !== "all" && log.actionType !== logActionFilter) return false;
      if (logResultFilter !== "all" && log.resultStatus !== logResultFilter) return false;
      if (!q) return true;
      const toolName = getToolBrandMeta(log.toolId, adapters).name;
      // 同时匹配写入时的中文原文与当前语种的渲染文本，避免英文界面搜不到日志。
      const rendered = formatLogMessage(log, resolvedLocale);
      return [log.messageSanitized, rendered, toolName, log.toolId, log.errorCode ?? ""]
        .join(" ")
        .toLowerCase()
        .includes(q);
    });
  }, [
    logsPaneMounted,
    logs,
    logToolFilter,
    logActionFilter,
    logResultFilter,
    deferredLogSearch,
    adapters,
    resolvedLocale,
  ]);

  useEffect(() => {
    if (!logsPaneMounted) return;
    const validIds = new Set(filteredLogs.map((l) => l.id));
    setSelectedLogIds((prev) => {
      const valid = prev.filter((id) => validIds.has(id));
      return valid.length === prev.length ? prev : valid;
    });
  }, [logsPaneMounted, filteredLogs]);

  // 全局桌面快捷键：Cmd/Ctrl+K 命令面板，/ 聚焦列表搜索，Cmd/Ctrl+, 打开设置，Cmd/Ctrl+1~5 切换主工作区
  useEffect(() => {
    if (!onboardingResolved || onboardingOpen) return;
    const onKeyDown = (e: KeyboardEvent) => {
      // 只拦模态层：账号详情抽屉是非模态检视面板，开着时仍应能用 ⌘K
      if (document.querySelector('[role="alertdialog"], [role="dialog"][aria-modal="true"]')) return;
      const target = e.target as HTMLElement | null;
      const isEditing =
        Boolean(target) &&
        (target!.tagName === "INPUT" ||
          target!.tagName === "TEXTAREA" ||
          target!.tagName === "SELECT" ||
          target!.isContentEditable);

      if (!e.metaKey && !e.ctrlKey && !e.altKey) {
        if (e.key === "/" && !isEditing && searchInputRef.current) {
          e.preventDefault();
          searchInputRef.current.focus();
        }
        return;
      }
      if (e.altKey) return;

      const key = e.key.toLowerCase();
      if (key === "k") {
        e.preventDefault();
        setPaletteOpen(true);
        return;
      }
      if (key === "\\" && !e.shiftKey) {
        e.preventDefault();
        setSidebarCollapsed((v) => !v);
        return;
      }
      if (isEditing) return;
      if (key === ",") {
        e.preventDefault();
        setNav("settings");
      } else if (key === "1") {
        e.preventDefault();
        setNav("all");
      } else if (key === "2") {
        e.preventDefault();
        setNav("api_assets");
      } else if (key === "3") {
        e.preventDefault();
        setNav("agents");
      } else if (key === "4") {
        e.preventDefault();
        setNav("routing");
      } else if (key === "5") {
        e.preventDefault();
        setNav("logs");
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onboardingResolved, onboardingOpen]);

  // 只有 macOS 走 `titleBarStyle: "Overlay"`（见 tauri.conf.json），窗口没有原生标题栏，
  // 因此需要为左上角红绿灯按钮预留高度并自绘拖拽区。Windows / Linux 仍是原生装饰，
  // 再预留这 40px 就变成「原生标题栏 + 一条空白」的双层标题。
  const reservesTrafficLightSpace = useMemo(() => {
    if (typeof navigator === "undefined") return true;
    return !/windows|linux/i.test(navigator.userAgent);
  }, []);
  const isWindows = useMemo(() => {
    if (typeof navigator === "undefined") return false;
    return /windows/i.test(navigator.userAgent);
  }, []);
  const usesCustomTitleBar = reservesTrafficLightSpace || isWindows;

  const ua = typeof navigator !== "undefined" ? navigator.userAgent.toLowerCase() : "";
  const autoStartDescription = ua.includes("windows")
    ? t("settings.autoStartWin")
    : ua.includes("linux")
      ? t("settings.autoStartLinux")
      : t("settings.autoStartMac");

  const groupedLogs = useMemo(() => {
    const groups: Array<{ day: string; items: ActionLogItem[] }> = [];
    for (const log of filteredLogs) {
      const day = formatLogDayLabel(log.createdAt);
      const last = groups[groups.length - 1];
      if (last && last.day === day) {
        last.items.push(log);
      } else {
        groups.push({ day, items: [log] });
      }
    }
    return groups;
  }, [filteredLogs]);

  const visibleLogIds = useMemo(() => filteredLogs.map((l) => l.id), [filteredLogs]);
  const selectedLogIdSet = useMemo(() => new Set(selectedLogIds), [selectedLogIds]);
  const allVisibleLogsSelected =
    visibleLogIds.length > 0 && visibleLogIds.every((id) => selectedLogIdSet.has(id));

  const toggleSelectLog = useCallback((id: number) => {
    setSelectedLogIds((prev) =>
      prev.includes(id) ? prev.filter((item) => item !== id) : [...prev, id]
    );
  }, []);

  const toggleSelectAllVisibleLogs = () => {
    if (allVisibleLogsSelected) {
      setSelectedLogIds([]);
    } else {
      setSelectedLogIds(visibleLogIds);
    }
  };

  // 用 useCallback 固定引用：它会进入 ⌘K 面板的依赖数组，
  // 普通函数每次渲染都是新引用，会让整个面板列表无谓重建。
  const openImportModal = useCallback(
    (defaultMethod?: AuthMethod, toolId?: ToolId) => {
      setBindTargetAccount(null);
      setImportDefaultMethod(defaultMethod);
      setImportPresetTool(toolId ?? activeToolFilter);
      setImportOpen(true);
    },
    [activeToolFilter]
  );

  const handleOpenAccountDetail = useCallback((target: AccountSummary) => {
    detailReturnFocusRef.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setDetailAccountId(target.id);
  }, []);

  const openBindModal = useCallback(
    (account: AccountSummary, preferredMethod?: AuthMethod) => {
      setImportOpen(false);
      setImportDefaultMethod(preferredMethod);
      setImportPresetTool(account.toolId);
      setBindTargetAccount(account);
    },
    []
  );

  const activeToolMeta = activeToolFilter
    ? getToolBrandMeta(activeToolFilter, adapters)
    : undefined;
  const activeToolSupportsClaim = activeToolFilter
    ? (adapters.find((a) => a.id === activeToolFilter)?.capabilities.supportsDailyClaim ?? false)
    : true;
  const isBatchBusy = Boolean(batchProgress?.running);

  // ⌘K 面板：仅在打开时计算，避免平时每次账号/状态变更都全量排序与拼接字符串
  const paletteItems = useMemo<CommandItem[]>(() => {
    if (!paletteOpen) return [];
    // 与台账同序：最该处理的账号排在最前，⌘K 打开即可回车；不随当前页面裁剪
    const accountItems: CommandItem[] = sortLedgerAccounts(subscriptionAccounts, "risk").map((acc) => {
      const q = toQuotaView(acc);
      const meta =
        q.pct !== null
          ? `${q.pct}%`
          : q.kind === "balance"
            ? `${formatQuotaNumber(q.remaining ?? 0)} ${localizedQuotaUnit(q.unit, t)}`
            : t("palette.noQuota");
      return {
        id: `acc:${acc.id}`,
        group: t("palette.group.accounts"),
        label: accountDisplayLabel(acc, t, adapters),
        meta,
        keywords: `${acc.uidMasked} ${acc.emailMasked ?? ""} ${getToolBrandMeta(acc.toolId, adapters).name}`,
        icon: UserRound,
        toolId: acc.toolId,
        run: () => {
          detailReturnFocusRef.current = null;
          setDetailAccountId(acc.id);
        },
      };
    });

    const providerItems: CommandItem[] = apiProviders.map((provider) => ({
      id: `api:${provider.id}`,
      group: t("palette.group.providers"),
      label: provider.name,
      meta: t("palette.keyCount", { count: accountCountByTool.get(provider.id) ?? 0 }),
      keywords: `api key ${provider.baseUrl} ${provider.wireProtocol}`,
      icon: KeyRound,
      toolId: provider.id,
      run: () => setNav(provider.id),
    }));

    const actionItems: CommandItem[] = [
      {
        id: "act:claim",
        group: t("palette.group.actions"),
        label: scopedStats.batchClaimableCount > 0
          ? `${t("dashboard.claimAll", { count: scopedStats.batchClaimableCount })}`
          : t("status.claimAvailable"),
        icon: Sparkles,
        keywords: "claim 签到 领取 簽到 領取 daily",
        run: () =>
          void claimDailyBatch(
            undefined,
            activeToolFilter,
            scopedStats.claimActionState === "verify_and_claim"
          ),
      },
      {
        id: "act:refresh",
        group: t("palette.group.actions"),
        label: t("dashboard.refreshQuotas"),
        icon: RefreshCw,
        keywords: "refresh 查额 查額 重新整理 quota",
        run: () => void refreshAllQuotas(activeToolFilter),
      },
      {
        id: "act:import",
        group: t("palette.group.actions"),
        label: t("dashboard.importAccount"),
        icon: Plus,
        keywords: "import add 新增 匯入 導入",
        run: () => openImportModal(),
      },
      {
        id: "act:gateway",
        group: t("palette.group.actions"),
        label: gateway.running ? t("dashboard.stopGateway") : t("dashboard.startGateway"),
        icon: Power,
        keywords: "gateway 网关 閘道 proxy",
        run: () => void toggleGateway(),
      },
      {
        id: "act:theme",
        group: t("palette.group.actions"),
        label: t("common.toggleTheme"),
        icon: theme === "dark" ? Sun : Moon,
        keywords: "theme dark light 主题 深色 浅色 主題 淺色",
        run: () => toggleTheme(),
      },
      {
        id: "act:sidebar",
        group: t("palette.group.actions"),
        label: sidebarCollapsed
          ? t("dashboard.expandSidebar")
          : t("dashboard.collapseSidebar"),
        icon: sidebarCollapsed ? PanelLeftOpen : PanelLeftClose,
        keywords: "sidebar collapse expand rail 侧栏 侧边栏 收起 展开 側欄 收合",
        run: () => setSidebarCollapsed((v) => !v),
      },
    ];

    const navItems: CommandItem[] = [
      { id: "nav:all", group: t("palette.group.nav"), label: t("dashboard.navSubscriptions"), icon: ShieldCheck, keywords: "accounts 订阅 账号 訂閱 帳號", run: () => setNav("all") },
      { id: "nav:api_assets", group: t("palette.group.nav"), label: t("dashboard.navApiAssets"), icon: KeyRound, keywords: "api key 厂商 廠商", run: () => setNav("api_assets") },
      { id: "nav:agents", group: t("palette.group.nav"), label: t("dashboard.navAgents"), icon: Link2, keywords: "agent pool 号池 號池 排程", run: () => setNav("agents") },
      { id: "nav:routing", group: t("palette.group.nav"), label: t("dashboard.navRouting"), icon: Radio, keywords: "routing trace 路由 觀測", run: () => setNav("routing") },
      { id: "nav:logs", group: t("palette.group.nav"), label: t("dashboard.navLogs"), icon: ScrollText, keywords: "logs 日志 审计 日誌 稽核", run: () => setNav("logs") },
      { id: "nav:settings", group: t("palette.group.nav"), label: t("dashboard.navSettings"), icon: Settings, keywords: "settings 设置 偏好 設定", run: () => setNav("settings") },
    ];

    return [...accountItems, ...providerItems, ...actionItems, ...navItems];
  }, [
    paletteOpen,
    subscriptionAccounts,
    apiProviders,
    accountCountByTool,
    adapters,
    scopedStats.batchClaimableCount,
    scopedStats.claimActionState,
    activeToolFilter,
    gateway.running,
    theme,
    toggleTheme,
    sidebarCollapsed,
    claimDailyBatch,
    refreshAllQuotas,
    toggleGateway,
    openImportModal,
    t,
  ]);

  const boundAgentCount = useMemo(
    () => visibleAgentBindings.filter((b) => b.mountedPoolIds.length > 0).length,
    [visibleAgentBindings]
  );
  const driftedAgentCount = useMemo(
    () => visibleAgentBindings.filter((b) => b.status === "drifted").length,
    [visibleAgentBindings]
  );

  const headerTitle = useMemo(() => {
    if (isApiAssetsSection) {
      if (isApiProviderToolId(nav)) {
        const provider = apiProviders.find((p) => p.id === nav);
        if (provider) return t("dashboard.titleApiProvider", { name: provider.name });
      }
      return t("dashboard.titleApiAssets");
    }
    if (nav === "pools" || nav === "agents") return t("dashboard.titleAgents");
    if (nav === "routing") return t("dashboard.titleRouting");
    if (nav === "logs") return t("dashboard.titleLogs");
    if (nav === "settings") return t("dashboard.titleSettings");
    if (activeToolMeta) {
      return t("dashboard.titleToolAccounts", { name: activeToolMeta.name });
    }
    return t("dashboard.titleAllAccounts");
  }, [nav, activeToolMeta, isApiAssetsSection, apiProviders, t]);

  // 副标题不再复述指标条里已经有的数字，改为「指标条没有的信息」：
  // 数据新鲜度与工具覆盖面。
  const latestSyncLabel = useMemo(() => {
    let newest = 0;
    for (const acc of scopeAccounts) {
      const iso = acc.latestQuota?.fetchedAt;
      if (!iso) continue;
      const ts = Date.parse(iso);
      if (Number.isFinite(ts) && ts > newest) newest = ts;
    }
    if (!newest) return t("time.notSynced");
    return formatRelativeSyncTime(new Date(newest).toISOString());
  }, [scopeAccounts, t]);

  const headerSubtitle = useMemo(() => {
    // 装载期间不给「0 个工具 / 0 条采样」这类还没成立的数字，避免先显示再跳变
    if (isInitializing) return t("dashboard.subtitleInit");
    if (isApiAssetsSection) {
      return t("dashboard.subtitleApi", {
        providers: apiProviders.length,
        keys: apiKeyCount,
      });
    }
    if (nav === "pools" || nav === "agents") {
      const drift =
        driftedAgentCount > 0
          ? t("dashboard.subtitleAgentsDrift", { count: driftedAgentCount })
          : "";
      return `${t("dashboard.subtitleAgents", {
        bound: boundAgentCount,
        total: visibleAgentBindings.length,
      })}${drift}`;
    }
    if (nav === "routing") {
      const gwStatus = gateway.running
        ? t("dashboard.subtitleRoutingRunning", { host: gateway.host, port: gateway.port })
        : t("dashboard.subtitleRoutingStopped");
      return t("dashboard.subtitleRouting", {
        status: gwStatus,
        count: traces.length,
      });
    }
    if (nav === "logs") {
      const noise =
        logStats.noiseActiveCount > 0
          ? t("dashboard.subtitleLogsNoise", { count: logStats.noiseActiveCount })
          : "";
      return `${t("dashboard.subtitleLogs", {
        active: logStats.activeCount,
        archived: logStats.archivedCount,
      })}${noise}`;
    }
    if (nav === "settings") {
      return t("dashboard.subtitleSettings", {
        adapters: adapters.length,
        running: scopedStats.runningClientsCount,
      });
    }
    if (activeToolMeta) {
      return t("dashboard.subtitleTool", {
        tagline: activeToolMeta.tagline,
        sync: latestSyncLabel,
      });
    }
    return t("dashboard.subtitleAll", {
      tools: sidebarTools.length,
      sync: latestSyncLabel,
    });
  }, [
    nav,
    isInitializing,
    latestSyncLabel,
    sidebarTools.length,
    boundAgentCount,
    visibleAgentBindings.length,
    driftedAgentCount,
    gateway,
    traces.length,
    logStats,
    adapters.length,
    scopedStats,
    activeToolMeta,
    isApiAssetsSection,
    apiProviders.length,
    apiKeyCount,
    t,
  ]);

  const isInteractiveTarget = (target: EventTarget | null) => {
    const el = target as HTMLElement | null;
    return (
      !!el &&
      !!el.closest('button, a, input, select, textarea, [role="button"], [role="tab"]')
    );
  };
  const isTauri = () => typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

  // 手动触发窗口拖动（比 data-tauri-drag-region 更可靠，且可精确排除按钮区域）
  // 仅在鼠标真正移动超过阈值后才进入系统拖拽，避免“按下即拖”吞掉单击/双击
  const dragCleanupRef = useRef<(() => void) | null>(null);
  useEffect(() => () => {
    dragCleanupRef.current?.();
  }, []);

  const onTitleBarMouseDown = (e: {
    button?: number;
    clientX?: number;
    clientY?: number;
    target: EventTarget | null;
  }) => {
    if (e.button !== 0 || isInteractiveTarget(e.target) || !isTauri()) return;
    dragCleanupRef.current?.();
    const startX = e.clientX ?? 0;
    const startY = e.clientY ?? 0;
    let moved = false;
    const cleanup = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", cleanup);
      window.removeEventListener("blur", cleanup);
      if (dragCleanupRef.current === cleanup) {
        dragCleanupRef.current = null;
      }
    };
    const onMove = (ev: MouseEvent) => {
      if (moved) return;
      if (Math.hypot(ev.clientX - startX, ev.clientY - startY) < 4) return;
      moved = true;
      cleanup();
      try {
        void getCurrentWindow().startDragging();
      } catch {
        /* ignore */
      }
    };
    dragCleanupRef.current = cleanup;
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", cleanup);
    window.addEventListener("blur", cleanup);
  };

  const onTitleBarDoubleClick = (e?: { target: EventTarget | null }) => {
    if (isInteractiveTarget(e?.target ?? null) || !isTauri()) return;
    void (async () => {
      try {
        const win = getCurrentWindow();
        if (await win.isMaximized()) {
          await win.unmaximize();
        } else {
          await win.maximize();
        }
      } catch {
        /* ignore */
      }
    })();
  };

  /**
   * 点击「N 需在卡片手动领取」：切到「今日待领」筛选，滚动到第一个手动领取账号
   * 并短暂高亮，省得用户自己在长列表里找。
   */
  const handleFocusManualClaim = useCallback(() => {
    // 在当前作用域里找（而非全量 accounts）：按钮只在作用域含手动领取账号时出现，
    // 目标必须与统计口径一致，否则会跳到一个当前视图里根本不存在的账号。
    const target = scopeAccounts.find(
      (acc) => isManualClaimOnlyTool(acc.toolId) && isAccountClaimable(acc, adapters)
    );
    if (searchQuery.trim()) setSearchQuery("");
    setStatusFilter("claimable");
    if (!target) return;
    if (focusAccountTimerRef.current !== null) {
      window.clearTimeout(focusAccountTimerRef.current);
    }
    if (focusScrollTimerRef.current !== null) {
      window.clearTimeout(focusScrollTimerRef.current);
    }
    setFocusAccountId(target.id);
    // 等筛选后的列表渲染完再滚动
    focusScrollTimerRef.current = window.setTimeout(() => {
      focusScrollTimerRef.current = null;
      // jsdom / 老 WebView 可能没有 scrollIntoView，缺失时静默跳过（高亮仍生效）
      document
        .getElementById(`account-${target.id}`)
        ?.scrollIntoView?.({ behavior: "smooth", block: "center" });
    }, 120);
    focusAccountTimerRef.current = window.setTimeout(() => {
      focusAccountTimerRef.current = null;
      setFocusAccountId(null);
    }, 2600);
  }, [scopeAccounts, adapters, searchQuery]);

  useEffect(
    () => () => {
      if (focusAccountTimerRef.current !== null) {
        window.clearTimeout(focusAccountTimerRef.current);
      }
      if (focusScrollTimerRef.current !== null) {
        window.clearTimeout(focusScrollTimerRef.current);
      }
    },
    []
  );

  const isFiltered = Boolean(searchQuery.trim()) || statusFilter !== "all";
  const showFilterToolbar =
    scopeAccounts.length > 0 &&
    (nav === "all" || scopeAccounts.length > 1 || isFiltered);
  const currentLogTotal =
    logScope === "archived" ? logStats.archivedCount : logStats.activeCount;

  const [quickstartOpenTrigger, setQuickstartOpenTrigger] = useState(0);

  const handleDismissQuickstart = useCallback(() => {
    persistQuickstartDismissed(true);
    setQuickstartDismissed(true);
    setQuickstartForcedOpen(false);
  }, []);

  const handleReopenQuickstart = useCallback(() => {
    persistQuickstartDismissed(false);
    setQuickstartDismissed(false);
    setQuickstartForcedOpen(true);
    setQuickstartOpenTrigger((n) => n + 1);
  }, []);

  const hasQuickstartAccounts = accounts.length > 0;
  const hasQuickstartBoundAgents = useMemo(
    () =>
      agentBindings.some(
        (b) => b.status === "bound" && b.mountedPoolIds.length > 0
      ),
    [agentBindings]
  );
  const detectedAgentCount = useMemo(
    () => agentBindings.filter((b) => b.installed).length,
    [agentBindings]
  );
  const quickstartCapsuleEnabled = Boolean(appSettings.capsuleEnabled);
  const allQuickstartDone =
    hasQuickstartAccounts &&
    hasQuickstartBoundAgents &&
    gateway.running &&
    quickstartCapsuleEnabled;

  // 若挂载时四项核心步骤均已完成且用户未手动重新打开，静默视为已收起，不打扰老用户。
  useEffect(() => {
    if (
      quickstartAutoDismissedRef.current ||
      quickstartForcedOpen ||
      quickstartDismissed ||
      !isWorkspaceReady ||
      isInitializing
    ) {
      return;
    }
    quickstartAutoDismissedRef.current = true;
    if (allQuickstartDone) {
      persistQuickstartDismissed(true);
      setQuickstartDismissed(true);
    }
  }, [
    allQuickstartDone,
    isInitializing,
    isWorkspaceReady,
    quickstartDismissed,
    quickstartForcedOpen,
  ]);

  const handleEnableCapsuleFromQuickstart = useCallback(() => {
    if (capsuleEnabling || quickstartCapsuleEnabled) return;
    setCapsuleEnabling(true);
    void Promise.resolve(saveAppSettings({ capsuleEnabled: true }, true)).finally(() => {
      setCapsuleEnabling(false);
    });
  }, [capsuleEnabling, quickstartCapsuleEnabled, saveAppSettings]);

  const showQuickstart =
    isWorkspaceReady &&
    !isInitializing &&
    onboardingResolved &&
    !onboardingOpen &&
    !quickstartDismissed &&
    (!allQuickstartDone || quickstartForcedOpen);

  useViewScene(mainScrollRef, viewKey);

  const handleCloseDetailDrawer = useCallback(() => {
    setDetailAccountId(null);
  }, []);

  const handleOnboardingSelectLocale = useCallback(
    (nextLocale: LocalePreference) => {
      void saveAppSettings({ locale: nextLocale }, true);
    },
    [saveAppSettings]
  );

  const handleImportBackupSuccess = useCallback(
    (res: ApplyBackupResult) => {
      backupRestoredRef.current = true;
      showToast(
        t("backup.importDoneSummary", {
          imported: res.importedAccounts,
          overwritten: res.overwrittenAccounts,
          skipped: res.skippedAccounts,
          api: res.importedApiProviders,
          pools: res.importedPools,
        }),
        "success"
      );
    },
    [showToast, t]
  );

  const handleImportBackupClose = useCallback(() => {
    setImportBackupOpen(false);
    if (backupRestoredRef.current) {
      backupRestoredRef.current = false;
      if (onboardingOpen) {
        markOnboardingCompleted();
        handleCloseOnboarding();
      }
    }
  }, [onboardingOpen, handleCloseOnboarding]);

  // 侧栏导航统一由这里收口：切分区时顺带清掉账号高亮、复位 API 新建序号，
  // 让侧栏组件只表达「跳到哪个分区」，不感知这些内部状态。
  const handleNavigateAccounts = useCallback(() => {
    setHighlightAgentId(null);
    setNav("all");
  }, []);
  const handleNavigateApiAssets = useCallback(() => {
    setHighlightAgentId(null);
    setApiCreateSeq(0);
    setNav("api_assets");
  }, []);
  const handleNavigateAgents = useCallback(() => {
    setHighlightAgentId(null);
    setNav("agents");
  }, []);
  const handleNavigateRouting = useCallback(() => {
    setHighlightAgentId(null);
    setNav("routing");
  }, []);
  const handleNavigateLogs = useCallback(() => setNav("logs"), []);
  const handleNavigateSettings = useCallback(() => setNav("settings"), []);
  const handleToggleGateway = useCallback(() => {
    void toggleGateway();
  }, [toggleGateway]);
  const handleRunUpdatePrimaryAction = useCallback(() => {
    void runUpdatePrimaryAction();
  }, [runUpdatePrimaryAction]);

  // 网关或批量任务仍在跑时直接退出会中断进行中的请求，先让用户确认。
  const quitNeedsConfirm = gateway.running || Boolean(batchProgress?.running);
  const handleRequestQuit = useCallback(() => {
    if (quitNeedsConfirm) {
      setConfirmQuitOpen(true);
    } else {
      void quitApp();
    }
  }, [quitNeedsConfirm, quitApp]);

  // 保活分区用 memo 包裹，传给它们的回调必须是稳定引用，否则 memo 形同虚设。
  const handleDismissUpdateBanner = useCallback(() => setUpdateBannerDismissed(true), []);
  const handleOpenRestoreBackup = useCallback(() => setImportBackupOpen(true), []);
  const handleClearAccountFilters = useCallback(() => {
    setSearchQuery("");
    setStatusFilter("all");
  }, []);
  const handleInitialTabConsumed = useCallback(() => setSettingsInitialTab(undefined), []);
  const handleOpenPluginSettings = useCallback(() => {
    setSettingsInitialTab("plugins");
    setNav("settings");
  }, []);
  const handleSelectApiProvider = useCallback(
    (id: string | null) => setNav(id ?? "api_assets"),
    []
  );
  const handleOpenRoutingSimulation = useCallback((poolId?: string) => {
    setSimDefaultPoolId(poolId);
    setSimDefaultModelId(undefined);
    setSimModalOpen(true);
  }, []);

  const handleSelectTool = useCallback((id: "all" | ToolId) => {
    setHighlightAgentId(null);
    setNav(id);
  }, []);
  const handleCycleLedgerSort = useCallback(() => {
    const order: LedgerSortKey[] = ["risk", "quota-asc", "quota-desc", "recent"];
    setLedgerSort((prev) => order[(order.indexOf(prev) + 1) % order.length]);
  }, []);
  const handleToggleStatusFilter = useCallback((filter: Exclude<AccountFilter, "all">) => {
    setStatusFilter((prev) => (prev === filter ? "all" : filter));
  }, []);

  // 引导判定完成前不渲染工作台：否则就绪当帧会先把工作台画出来，
  // 随后 effect 才切到向导，造成一帧闪烁。
  if (!onboardingResolved) {
    return <div className="h-full w-full bg-[var(--surface-canvas)]" aria-busy="true" />;
  }

  /* 引导页 → 工作台的转场采用「顺序交接」而非「叠层淡出」：
     引导页实例全程只挂载一次（此前退场时会再渲染一份全新实例，
     内部 step 状态归零、插件列表重新加载，用户看到的是「向导瞬间弹回
     第 0 步再淡出」），退场动画播完才挂载工作台。
     好处有三：不闪断、不叠帧、也不用在同一帧里同时绘制两套重界面。 */
  if (onboardingOpen) {
    return (
      <div
        className={`h-full w-full ${onboardingExiting ? "animate-onboarding-exit pointer-events-none" : ""}`}
      >
        <OnboardingWizard
          open
          isTauriRuntime={isTauriRuntime}
          detectedAgentIds={detectedAgentIds}
          theme={theme}
          onToggleTheme={toggleTheme}
          onSelectLocale={handleOnboardingSelectLocale}
          onRestoreBackup={() => setImportBackupOpen(true)}
          suspendShortcuts={importBackupOpen}
          onComplete={handleCloseOnboarding}
          onSkip={handleCloseOnboarding}
          onToast={showToast}
          gatewayAddr={`${gateway.host}:${gateway.port}`}
        />
        <ImportBackupModal
          open={importBackupOpen}
          onClose={handleImportBackupClose}
          onSuccess={handleImportBackupSuccess}
        />
      </div>
    );
  }

  return (
    // 画布色统一走 --surface-canvas token。此前这里硬编码 #f6f7f9 / #0c0d10，
    // 而吸顶工具栏用的是 #f4f6f8 / #0b0c0f——两者差 2~3 个 RGB 值，
    // 在吸顶条与画布交界处形成一条肉眼可见的色差缝。
    // 同时把侧栏宽度暴露成 --sidebar-w，供台账批量操作栏跟随折叠状态。
    <div
      className={`relative flex h-full overflow-hidden bg-[var(--surface-canvas)] text-zinc-900 dark:text-zinc-100 ${
        workspaceRevealing ? "animate-workspace-reveal" : ""
      }`}
      style={
        {
          "--sidebar-w": sidebarCollapsed ? "56px" : "208px",
        } as React.CSSProperties
      }
    >
      {workspaceRevealing && (
        /* 地平线辉光：用径向渐变代替「大面积高斯模糊」。
           blur-3xl 意味着 64px 半径的模糊图层，而 sweep 动画还会缩放它，
           Chromium 必须逐帧重新栅格化——在 Windows WebView2 上是明显卡顿源。
           径向渐变在视觉上几乎等价，成本几乎为零。 */
        <div
          aria-hidden="true"
          className="pointer-events-none absolute -top-44 left-1/2 z-40 h-64 w-[760px] -translate-x-1/2 animate-horizon-sweep"
          style={{
            backgroundImage:
              "radial-gradient(ellipse 50% 50% at 50% 50%, rgb(16 185 129 / 0.24), rgb(45 212 191 / 0.09) 46%, transparent 72%)",
          }}
        />
      )}
      <DashboardSidebar
        collapsed={sidebarCollapsed}
        onExpand={() => setSidebarCollapsed(false)}
        onCollapse={() => setSidebarCollapsed(true)}
        reservesTrafficLightSpace={reservesTrafficLightSpace}
        isWindows={isWindows}
        onTitleBarMouseDown={onTitleBarMouseDown}
        onTitleBarDoubleClick={onTitleBarDoubleClick}
        nav={nav}
        isAccountSection={isAccountSection}
        isApiAssetsSection={isApiAssetsSection}
        isInitializing={isInitializing}
        subscriptionCount={subscriptionAccounts.length}
        apiKeyCount={apiKeyCount}
        boundAgentCount={boundAgentCount}
        agentBindingCount={visibleAgentBindings.length}
        driftedAgentCount={driftedAgentCount}
        traceCount={traces.length}
        activeLogCount={logStats.activeCount}
        gateway={gateway}
        gatewayBusy={gatewayBusy}
        onToggleGateway={handleToggleGateway}
        updateAvailable={hasUpdate}
        updateVersion={updateInfo?.latestVersion ?? ""}
        updateInstalling={updateInstalling}
        updatePrimaryLabel={updatePrimaryLabel}
        onRunUpdatePrimaryAction={handleRunUpdatePrimaryAction}
        theme={theme}
        onToggleTheme={toggleTheme}
        closeToTray={appSettings.closeToTray !== false}
        onRequestQuit={handleRequestQuit}
        onOpenPalette={() => setPaletteOpen(true)}
        onNavigateAccounts={handleNavigateAccounts}
        onNavigateApiAssets={handleNavigateApiAssets}
        onNavigateAgents={handleNavigateAgents}
        onNavigateRouting={handleNavigateRouting}
        onNavigateLogs={handleNavigateLogs}
        onNavigateSettings={handleNavigateSettings}
        quickstartSlot={
          showQuickstart ? (
            <QuickstartChecklist
              hasAccounts={hasQuickstartAccounts}
              hasBoundAgents={hasQuickstartBoundAgents}
              detectedAgentCount={detectedAgentCount}
              gatewayRunning={gateway.running}
              gatewayAddr={`${gateway.host}:${gateway.port}`}
              gatewayBusy={gatewayBusy}
              capsuleEnabled={quickstartCapsuleEnabled}
              capsuleBusy={capsuleEnabling}
              sidebarCollapsed={sidebarCollapsed}
              defaultOpen={quickstartForcedOpen}
              openTrigger={quickstartOpenTrigger}
              onAddAccount={() => openImportModal()}
              onOpenAgents={() => setNav("agents")}
              onStartGateway={() => {
                if (!gateway.running) void toggleGateway();
              }}
              onEnableCapsule={handleEnableCapsuleFromQuickstart}
              onOpenRouting={() => setNav("routing")}
              onDismiss={handleDismissQuickstart}
            />
          ) : undefined
        }
      />

      <div className="@container flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
        <header
          onMouseDown={usesCustomTitleBar ? onTitleBarMouseDown : undefined}
          onDoubleClick={usesCustomTitleBar ? onTitleBarDoubleClick : undefined}
          className={`relative z-20 flex shrink-0 items-start justify-between gap-x-2 border-b border-zinc-200/60 bg-white pb-2.5 pt-2 transition-[padding] duration-[240ms] ease-[var(--ease-out-fast)] dark:border-white/[0.06] dark:bg-[var(--surface-sidebar)] ${
            reservesTrafficLightSpace && sidebarCollapsed ? "pl-10 pr-4" : "px-4"
          }`}
        >
          <div className="flex min-w-0 flex-1 flex-wrap items-center justify-between gap-x-3 gap-y-2">
            <div className="flex min-w-[160px] flex-1 items-center gap-2.5">
              {activeToolFilter && <ToolBrandIcon toolId={activeToolFilter} size="sm" decorative />}
              <div className="min-w-0">
                <h1 className="truncate text-lg font-semibold tracking-tight">{headerTitle}</h1>
                <p className="truncate text-xs text-zinc-500 dark:text-zinc-400">
                  {headerSubtitle}
                </p>
              </div>
            </div>

            <div className="flex flex-wrap items-center justify-end gap-1.5">
            {!isAccountSection && <BatchClaimBanner inline />}
            {isAccountSection && (
              <>
                {batchProgress ? (
                  <BatchClaimBanner inline />
                ) : (
                  <>
                    {scopeAccounts.length > 0 && (
                      <button
                        type="button"
                        onClick={() => void refreshAllQuotas(activeToolFilter)}
                        disabled={isBatchBusy}
                        title={activeToolMeta ? t("dashboard.refreshQuotas") : t("dashboard.refreshAll")}
                        aria-label={activeToolMeta ? t("dashboard.refreshQuotas") : t("dashboard.refreshAll")}
                        className="btn btn-icon btn-ghost h-[30px] w-[30px] shrink-0"
                      >
                        <RefreshCw className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                      </button>
                    )}

                    {scopeAccounts.length > 0 && activeToolSupportsClaim && (() => {
                      const hasPrimaryBatchCta =
                        scopedStats.claimActionState === "claimable" ||
                        scopedStats.claimActionState === "verify_and_claim";
                      const hasManualClaim =
                        scopedStats.manualClaimCount > 0 &&
                        scopedStats.claimActionState !== "all_claimed";

                      if (scopedStats.claimActionState === "all_claimed") {
                        return (
                          <span
                            role="status"
                            className="inline-flex shrink-0 whitespace-nowrap items-center gap-1.5 px-2 py-1 text-xs font-medium text-emerald-700 dark:text-emerald-400"
                          >
                            <CheckCircle2 className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                            {scopedStats.unclaimedAuthMissingCount > 0
                              ? t("dashboard.allClaimedWithAuth", { count: scopedStats.claimedCount })
                              : t("dashboard.allClaimed", { count: scopedStats.claimedCount })}
                          </span>
                        );
                      }

                      if (hasPrimaryBatchCta && hasManualClaim) {
                        const isVerify = scopedStats.claimActionState === "verify_and_claim";
                        const verifyLabel =
                          scopedStats.batchUnknownClaimCount > 0
                            ? t("dashboard.verifyAndClaim", { count: scopedStats.unknownClaimCount })
                            : t("dashboard.verifyStatus", { count: scopedStats.unknownClaimCount });
                        return (
                          <div className="inline-flex shrink-0 items-stretch rounded-[var(--radius-control)] shadow-[var(--shadow-brand-soft)]">
                            <button
                              type="button"
                              onClick={() =>
                                void claimDailyBatch(undefined, activeToolFilter, isVerify)
                              }
                              disabled={isBatchBusy}
                              title={
                                isVerify
                                  ? verifyLabel
                                  : t("dashboard.claimAll", { count: scopedStats.batchClaimableCount })
                              }
                              className="inline-flex items-center gap-1.5 rounded-l-[var(--radius-control)] bg-brand-700 px-2.5 py-1.5 text-xs font-medium whitespace-nowrap text-white shadow-[inset_0_1px_0_rgb(255_255_255/0.18)] transition hover:bg-brand-800 disabled:cursor-not-allowed disabled:opacity-45 dark:bg-brand-400 dark:text-zinc-950 dark:shadow-[inset_0_1px_0_rgb(255_255_255/0.28)] dark:hover:bg-brand-300"
                            >
                              {isVerify ? (
                                <ShieldCheck className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                              ) : (
                                <Sparkles className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                              )}
                              {isVerify
                                ? verifyLabel
                                : t("dashboard.claimAll", { count: scopedStats.batchClaimableCount })}
                            </button>
                            {/* 手动领取型工具（豆包）不进「一键领取」：点击切到「今日待领」并定位该账号 */}
                            <button
                              type="button"
                              onClick={handleFocusManualClaim}
                              title={t("dashboard.claimManualHint")}
                              className="inline-flex items-center gap-1 rounded-r-[var(--radius-control)] border-y border-r border-brand-700/20 bg-brand-50/85 px-2 py-1.5 text-xs font-medium whitespace-nowrap text-brand-800 transition hover:bg-brand-100/90 hover:text-brand-900 dark:border-brand-400/25 dark:bg-brand-400/12 dark:text-brand-300 dark:hover:bg-brand-400/20 dark:hover:text-brand-200"
                            >
                              {t("dashboard.claimManualSplit", { count: scopedStats.manualClaimCount })}
                              <ArrowRight className="h-3 w-3 shrink-0" aria-hidden="true" />
                            </button>
                          </div>
                        );
                      }

                      if (scopedStats.claimActionState === "claimable") {
                        return (
                          <button
                            type="button"
                            onClick={() => void claimDailyBatch(undefined, activeToolFilter)}
                            disabled={isBatchBusy}
                            title={t("dashboard.claimAll", { count: scopedStats.batchClaimableCount })}
                            className="btn btn-sm btn-primary gap-1.5 whitespace-nowrap"
                          >
                            <Sparkles className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                            {t("dashboard.claimAll", { count: scopedStats.batchClaimableCount })}
                          </button>
                        );
                      }

                      if (scopedStats.claimActionState === "verify_and_claim") {
                        const verifyLabel =
                          scopedStats.batchUnknownClaimCount > 0
                            ? t("dashboard.verifyAndClaim", { count: scopedStats.unknownClaimCount })
                            : t("dashboard.verifyStatus", { count: scopedStats.unknownClaimCount });
                        return (
                          <button
                            type="button"
                            onClick={() => void claimDailyBatch(undefined, activeToolFilter, true)}
                            disabled={isBatchBusy}
                            title={verifyLabel}
                            className="btn btn-sm btn-primary gap-1.5 whitespace-nowrap"
                          >
                            <ShieldCheck className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                            {verifyLabel}
                          </button>
                        );
                      }

                      if (hasManualClaim) {
                        return (
                          <button
                            type="button"
                            onClick={handleFocusManualClaim}
                            title={t("dashboard.claimManualHint")}
                            className="btn btn-sm btn-sky-soft gap-1.5 whitespace-nowrap"
                          >
                            <ArrowRight className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                            {t("dashboard.claimManualSolo", { count: scopedStats.manualClaimCount })}
                          </button>
                        );
                      }

                      if (scopedStats.unclaimedSnapshotMissingCount > 0) {
                        return (
                          <button
                            type="button"
                            onClick={() => setStatusFilter("attention")}
                            className="btn btn-sm btn-secondary gap-1.5 whitespace-nowrap"
                          >
                            <CircleAlert className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                            {t("dashboard.missingSnapshotCount", { count: scopedStats.unclaimedSnapshotMissingCount })}
                          </button>
                        );
                      }

                      return null;
                    })()}
                  </>
                )}

                {!activeToolFilter && (
                  <>
                    {(scopeAccounts.length > 0 || Boolean(batchProgress)) && (
                      <span
                        aria-hidden="true"
                        className="mx-0.5 h-4 w-px shrink-0 bg-zinc-200/80 dark:bg-white/10"
                      />
                    )}
                    <button
                      type="button"
                      onClick={() => openImportModal()}
                      title={t("dashboard.importAccount")}
                      aria-label={t("dashboard.importAccount")}
                      className="btn btn-sm btn-secondary gap-1 whitespace-nowrap"
                    >
                      <Plus className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                      {t("dashboard.importShort")}
                    </button>
                  </>
                )}
              </>
            )}

            {isApiAssetsSection && (
              <>
                <button
                  type="button"
                  onClick={() => setNav("agents")}
                  className="btn btn-sm btn-secondary gap-1.5 whitespace-nowrap"
                >
                  <Link2 className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  {t("dashboard.goBindAgent")}
                </button>
                <button
                  type="button"
                  onClick={() => setApiCreateSeq((n) => n + 1)}
                  className="btn btn-sm btn-primary gap-1.5 whitespace-nowrap"
                >
                  <Plus className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  {t("dashboard.addApiProvider")}
                </button>
              </>
            )}

          {(nav === "agents" || nav === "pools") && (
              <button
                type="button"
                onClick={() => {
                  setSimDefaultPoolId(undefined);
                  setSimDefaultModelId(undefined);
                  setSimModalOpen(true);
                }}
                className="btn btn-sm btn-primary gap-1.5 whitespace-nowrap"
              >
                <Play className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                {t("dashboard.testRouting")}
              </button>
            )}

            {nav === "routing" && (
              <button
                type="button"
                onClick={() => {
                  setSimDefaultPoolId(undefined);
                  setSimDefaultModelId(undefined);
                  setSimModalOpen(true);
                }}
                className="btn btn-sm btn-primary gap-1.5 whitespace-nowrap"
              >
                <Play className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                {t("dashboard.testRouting")}
              </button>
            )}

            </div>
          </div>

          {isWindows && (
            <div className="flex shrink-0 items-center self-start pt-0.5">
              <WindowsWindowControls />
            </div>
          )}

          <BatchProgressBar />
        </header>

        <CockpitActionBanner />

        {nav === "logs" && (
          <LogsToolbar
            allVisibleLogsSelected={allVisibleLogsSelected}
            filteredLogs={filteredLogs}
            logToolFilter={logToolFilter}
            setLogToolFilter={setLogToolFilter}
            logActionFilter={logActionFilter}
            setLogActionFilter={setLogActionFilter}
            logResultFilter={logResultFilter}
            setLogResultFilter={setLogResultFilter}
            logSearch={logSearch}
            setLogSearch={setLogSearch}
            selectedLogIds={selectedLogIds}
            setSelectedLogIds={setSelectedLogIds}
            setConfirmLogAction={setConfirmLogAction}
            toggleSelectAllVisibleLogs={toggleSelectAllVisibleLogs}
          />
        )}

        <main
          ref={mainScrollRef}
          className={`min-h-0 flex-1 ${
            isAccountSection
              ? "overflow-y-auto"
              : nav === "pools" || nav === "agents" || nav === "routing"
                ? "overflow-y-auto @3xl:flex @3xl:flex-col @3xl:overflow-hidden"
                : isApiAssetsSection && apiProviders.length > 0
                  ? "overflow-y-auto @xl:flex @xl:flex-col @xl:overflow-hidden"
                  : "overflow-y-auto px-4 py-3"
          }`}
        >
          {isPaneMounted("accounts") && (
            <div
              data-view-pane="accounts"
              data-active={viewKey === "accounts" ? "true" : undefined}
              hidden={viewKey !== "accounts"}
              className={viewKey === "accounts" ? "w-full" : "hidden"}
            >
              <ErrorBoundary>
              {/* 统一吸顶控制区（紧贴顶栏无缝衔接，内部包含工具切换 / 核心指标 / 搜索筛选，且全区支持滚轮滚动）

                  这里刻意用不透明底色而不是「半透明 + backdrop-blur」：
                  吸顶条压在滚动内容之上，半透明毛玻璃会让 Chromium 在
                  每一个滚动帧重新做一次背景采样 + 高斯模糊，
                  而底色 90% 不透明时模糊在视觉上几乎不可见——
                  纯亏。Windows WebView2 上这一处的开销最大。 */}
              <AccountsToolbar
                isInitializing={isInitializing}
                showFilterToolbar={showFilterToolbar}
                sidebarTools={sidebarTools}
                activeToolFilter={activeToolFilter}
                activeToolMeta={activeToolMeta}
                scopedStats={scopedStats}
                accountCountByTool={accountCountByTool}
                clientStatuses={clientStatuses}
                totalAccounts={subscriptionAccounts.length}
                onSelectTool={handleSelectTool}
                searchQuery={searchQuery}
                searchInputRef={searchInputRef}
                onSearchChange={setSearchQuery}
                nav={nav}
                viewMode={viewMode}
                shownViewMode={shownViewMode}
                viewModeGroupRef={viewModeGroupRef}
                viewModeIndicator={viewModeIndicator}
                onViewModeChange={setViewMode}
                ledgerSort={ledgerSort}
                onCycleLedgerSort={handleCycleLedgerSort}
                statusFilter={statusFilter}
                onStatusFilterChange={setStatusFilter}
                onToggleStatusFilter={handleToggleStatusFilter}
              />


              <MemoAccountsListView
                isInitializing={isInitializing}
                totalAccountCount={accounts.length}
                migrationFrozen={migrationFrozen}
                onMigrationFrozenChange={setMigrationFrozen}
                updateBannerDismissed={updateBannerDismissed}
                onDismissUpdateBanner={handleDismissUpdateBanner}
                onOpenSettings={handleNavigateSettings}
                activeToolFilter={activeToolFilter}
                activeToolMeta={activeToolMeta}
                scopeAccounts={scopeAccounts}
                clientStatuses={clientStatuses}
                visibleTools={visibleTools}
                launchingToolId={launchingToolId}
                onLaunchToolClient={handleLaunchToolClient}
                onImport={openImportModal}
                onOpenRestoreBackup={handleOpenRestoreBackup}
                nav={nav}
                viewMode={viewMode}
                onClearFilters={handleClearAccountFilters}
                filteredAccounts={filteredAccounts}
                sortedFlatAccounts={sortedFlatAccounts}
                groupedModules={groupedModules}
                ledgerSort={ledgerSort}
                onLedgerSortChange={setLedgerSort}
                focusAccountId={focusAccountId}
                selectedAccountIds={selectedAccountIds}
                onSelectedIdsChange={setSelectedAccountIds}
                onOpenDetail={handleOpenAccountDetail}
                onOpenBindModal={openBindModal}
                isFiltered={isFiltered}
              />
              </ErrorBoundary>
            </div>
          )}

          {isPaneMounted("api_assets") && (
            <div
              data-view-pane="api_assets"
              data-active={viewKey === "api_assets" ? "true" : undefined}
              hidden={viewKey !== "api_assets"}
              className={
                viewKey === "api_assets"
                  ? apiProviders.length > 0
                    ? "flex min-h-0 flex-1 flex-col"
                    : "w-full"
                  : "hidden"
              }
            >
              <ErrorBoundary>
                <Suspense fallback={<ViewLoadingFallback />}>
                  <LazyApiAssetsView
                    selectedProviderId={selectedApiProviderId}
                    onSelectProvider={handleSelectApiProvider}
                    createTriggerSeq={apiCreateSeq}
                    onCreateTriggerConsumed={handleApiCreateConsumed}
                  />
                </Suspense>
              </ErrorBoundary>
            </div>
          )}

          {isPaneMounted("agents") && (
            <div
              data-view-pane="agents"
              data-active={viewKey === "agents" ? "true" : undefined}
              hidden={viewKey !== "agents"}
              className={viewKey === "agents" ? "flex min-h-0 flex-1 flex-col" : "hidden"}
            >
              <ErrorBoundary>
                <Suspense fallback={<ViewLoadingFallback />}>
                  <LazyAgentBindingsView
                    active={viewKey === "agents"}
                    highlightAgentId={highlightAgentId}
                    onNavigate={setNav}
                    onOpenPluginSettings={handleOpenPluginSettings}
                  />
                </Suspense>
              </ErrorBoundary>
            </div>
          )}

          {isPaneMounted("routing") && (
            <div
              data-view-pane="routing"
              data-active={viewKey === "routing" ? "true" : undefined}
              hidden={viewKey !== "routing"}
              className={viewKey === "routing" ? "flex min-h-0 flex-1 flex-col" : "hidden"}
            >
              <ErrorBoundary>
                <Suspense fallback={<ViewLoadingFallback />}>
                  <LazyRoutingTraceView onOpenSimulation={handleOpenRoutingSimulation} />
                </Suspense>
              </ErrorBoundary>
            </div>
          )}

          {isPaneMounted("logs") && (
            <div
              data-view-pane="logs"
              data-active={viewKey === "logs" ? "true" : undefined}
              hidden={viewKey !== "logs"}
              className={viewKey === "logs" ? "w-full" : "hidden"}
            >
              <ErrorBoundary>
                <MemoLogsPanel
                  currentLogTotal={currentLogTotal}
                  filteredLogs={filteredLogs}
                  groupedLogs={groupedLogs}
                  selectedLogIds={selectedLogIds}
                  setConfirmLogAction={setConfirmLogAction}
                  toggleSelectLog={toggleSelectLog}
                />
              </ErrorBoundary>
            </div>
          )}

          {isPaneMounted("settings") && (
            <div
              data-view-pane="settings"
              data-active={viewKey === "settings" ? "true" : undefined}
              hidden={viewKey !== "settings"}
              className={viewKey === "settings" ? "w-full" : "hidden"}
            >
              <ErrorBoundary>
                <Suspense fallback={<ViewLoadingFallback />}>
                  <LazySettingsView
                    autoStartDescription={autoStartDescription}
                    externalPlugins={externalPlugins}
                    trustedDraft={trustedDraft}
                    setTrustedDraft={setTrustedDraft}
                    pathDrafts={pathDrafts}
                    setPathDrafts={setPathDrafts}
                    setPathDraftsDirty={setPathDraftsDirty}
                    reloadExternalPlugins={reloadExternalPlugins}
                    setConfirmLogAction={setConfirmLogAction}
                    initialTab={settingsInitialTab}
                    onInitialTabConsumed={handleInitialTabConsumed}
                    onOpenOnboarding={handleOpenOnboarding}
                    onReopenQuickstart={handleReopenQuickstart}
                  />
                </Suspense>
              </ErrorBoundary>
            </div>
          )}
        </main>
      </div>

      <ErrorBoundary>
      <ColdSwitchModal />
      {simModalOpen && (
        <PoolSimulationModal
          open={simModalOpen}
          defaultPoolId={simDefaultPoolId}
          defaultModelId={simDefaultModelId}
          onClose={() => setSimModalOpen(false)}
          onOpenRoutingView={() => setNav("routing")}
        />
      )}
      <ImportAccountModal
        open={importOpen || Boolean(bindTargetAccount)}
        defaultToolId={bindTargetAccount?.toolId ?? importPresetTool ?? activeToolFilter}
        defaultMethod={importDefaultMethod}
        targetAccount={bindTargetAccount}
        onOpenPluginSettings={() => {
          setImportOpen(false);
          setBindTargetAccount(null);
          setImportDefaultMethod(undefined);
          setImportPresetTool(undefined);
          setSettingsInitialTab("plugins");
          setNav("settings");
        }}
        onClose={() => {
          setImportOpen(false);
          setBindTargetAccount(null);
          setImportDefaultMethod(undefined);
          setImportPresetTool(undefined);
        }}
      />
      <ConfirmDialog
        open={Boolean(confirmLogAction)}
        title={confirmLogAction?.label ?? ""}
        description={confirmLogAction?.detail ?? ""}
        danger={confirmLogAction?.danger}
        confirmLabel={t("common.confirm")}
        onCancel={() => setConfirmLogAction(null)}
        onConfirm={async () => {
          const action = confirmLogAction;
          if (!action) {
            setConfirmLogAction(null);
            return;
          }
          try {
            const res = await action.run();
            if (res !== false) {
              setSelectedLogIds([]);
            }
          } finally {
            setConfirmLogAction(null);
          }
        }}
      />
      <ConfirmDialog
        open={confirmQuitOpen}
        title={t("dashboard.quitTitle")}
        description={
          gateway.running && batchProgress?.running
            ? t("dashboard.quitDescBoth")
            : gateway.running
              ? t("dashboard.quitDescGateway")
              : t("dashboard.quitDescBatch")
        }
        confirmLabel={t("dashboard.quitConfirm")}
        danger
        onCancel={() => setConfirmQuitOpen(false)}
        onConfirm={async () => {
          setConfirmQuitOpen(false);
          await quitApp();
        }}
      />

      <CommandPalette
        open={paletteOpen}
        onClose={() => setPaletteOpen(false)}
        items={paletteItems}
      />

      <AccountDrawer
        account={detailAccount}
        returnFocusTo={detailReturnFocusRef.current}
        onOpenBindModal={openBindModal}
        onClose={handleCloseDetailDrawer}
      />
      <ImportBackupModal
        open={importBackupOpen}
        onClose={handleImportBackupClose}
        onSuccess={handleImportBackupSuccess}
      />
      </ErrorBoundary>
    </div>
  );
}
