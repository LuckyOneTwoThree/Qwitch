import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  Activity,
  AlertTriangle,
  ArrowRight,
  ArrowUpDown,
  CheckCircle2,
  CircleAlert,
  Download,
  Globe,
  HardDriveDownload,
  KeyRound,
  Layers,
  LayoutGrid,
  LayoutList,
  Link2,
  Loader2,
  Lock,
  LogOut,
  MonitorCheck,
  Moon,
  PanelLeftClose,
  PanelLeftOpen,
  Play,
  Plus,
  Power,
  Radio,
  RefreshCw,
  ScrollText,
  Search,
  Settings,
  ShieldCheck,
  Sparkles,
  Sun,
  Table2,
  Upload,
  UserRound,
  X,
} from "lucide-react";
import { useFeedback, useQwitch } from "../context/QwitchContext";
import { AccountCard } from "../components/AccountCard";
import { AccountLedger } from "../components/ledger/AccountLedger";
import { AccountDrawer } from "../components/ledger/AccountDrawer";
import { CommandPalette, type CommandItem } from "../components/CommandPalette";
import {
  formatQuotaNumber,
  getLedgerSortLabel,
  sortLedgerAccounts,
  toQuotaView,
  type LedgerSortKey,
} from "../components/ledger/ledgerModel";
import { useI18n, type LocalePreference } from "../i18n";
import { accountDisplayLabel } from "../domain/accountLabel";
import { localizeBackendError } from "../i18n/backendErrors";
import { BatchClaimBanner } from "../components/BatchClaimBanner";
import { ColdSwitchModal } from "../components/ColdSwitchModal";
import { OnboardingWizard } from "../components/onboarding/OnboardingWizard";
import {
  markOnboardingCompleted,
  shouldAutoOpenOnboarding,
} from "../components/onboarding/onboardingPresets";
import { ImportAccountModal } from "../components/ImportAccountModal";
import { ImportBackupModal } from "../components/backup/ImportBackupModal";
import type { ApplyBackupResult } from "../types/backup";
import { ConfirmDialog } from "../components/ui/ConfirmDialog";
import { Tooltip } from "../components/ui/Tooltip";
import { useSlidingIndicator } from "../components/ui/useSlidingIndicator";
import { QwitchLogo, ToolBrandIcon } from "../components/ToolBrandIcon";
import { UpdateBanner } from "../components/UpdateBanner";
import { WindowsWindowControls } from "../components/WindowsWindowControls";
import { useUpdateActions } from "../context/useUpdateActions";
import { getPluginById, usePluginCatalog } from "../domain/pluginCatalog";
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
import { SettingsView, type SettingsTabId } from "./dashboard/SettingsView";
import { AgentBindingsView } from "./dashboard/AgentBindingsView";
import { RoutingTraceView } from "./dashboard/RoutingTraceView";
import { ApiAssetsView } from "./dashboard/ApiAssetsView";
import { isApiProviderToolId } from "../types/apiProvider";
import { PoolSimulationModal } from "../components/pool/PoolSimulationModal";
import { ErrorBoundary } from "../components/ui/ErrorBoundary";
import { MetricValue } from "../components/ui/MetricValue";
import { ToolScopeDropdown } from "../components/ui/ToolScopeDropdown";
import { useViewScene } from "../components/ui/gsap";
import { usePoolPrototype } from "../context/usePoolPrototypeStore";
import type { TargetAgentId, TrayNavigateTarget } from "../types/pool";

/** 客户端启停探测间隔：足够快以贴合「我刚关掉客户端」的心理预期，
 *  又不至于让 pgrep/ps 变成常驻 CPU 占用。 */
const CLIENT_STATUS_POLL_MS = 12_000;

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

function SecondAccountGhostCard({
  toolName,
  scopeHint,
  onClick,
}: {
  toolName: string;
  scopeHint: string;
  onClick: () => void;
}) {
  const { t } = useI18n();
  return (
    <button
      type="button"
      onClick={onClick}
      className="qwt-dot-grid group flex min-h-[168px] flex-col items-center justify-center rounded-2xl border border-dashed border-zinc-300/80 bg-white/55 p-4 text-center transition hover:border-brand-400/70 hover:bg-white dark:border-zinc-700/80 dark:bg-zinc-900/40 dark:hover:border-brand-500/50 dark:hover:bg-zinc-900/75"
    >
      <div className="qwt-cut-tr flex h-9 w-9 items-center justify-center rounded-xl border border-zinc-200/90 bg-white text-zinc-500 shadow-2xs transition group-hover:scale-105 group-hover:border-brand-300 group-hover:bg-brand-50/80 group-hover:text-brand-700 dark:border-zinc-700 dark:bg-zinc-800 dark:text-zinc-400 dark:group-hover:border-brand-500/50 dark:group-hover:bg-brand-950/50 dark:group-hover:text-brand-300">
        <Plus className="h-4 w-4" aria-hidden="true" />
      </div>
      <span className="mt-2.5 text-xs font-medium text-zinc-700 transition-colors group-hover:text-zinc-950 dark:text-zinc-300 dark:group-hover:text-zinc-100">
        {t("dashboard.addSecondAccount", { toolName })}
      </span>
      <span className="mt-0.5 text-label-xs text-zinc-500 dark:text-zinc-400">
        {scopeHint}
      </span>
    </button>
  );
}

export function Dashboard({
  externalNavTarget = null,
}: {
  externalNavTarget?: TrayNavigateTarget | null;
} = {}) {
  const { t, tn, resolvedLocale } = useI18n();
  const {
    isInitializing,
    isTauriRuntime,
    accounts,
    apiProviders = [],
    logs,
    logScope,
    logStats,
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
  const { batchProgress, updateInfo, showToast } = useFeedback();

  // 更新动作统一走 hook（安装 / 打开下载页），避免三处入口各自实现导致分叉
  const {
    installing: updateInstalling,
    runPrimaryAction: runUpdatePrimaryAction,
    primaryLabel: updatePrimaryLabel,
  } = useUpdateActions();
  const hasUpdate = Boolean(updateInfo?.updateAvailable);

  const {
    gateway,
    agentBindings,
    traces,
    toggleGateway,
    gatewayBusy,
    ensureUpstreamModels,
  } = usePoolPrototype();

  const mainScrollRef = useRef<HTMLElement | null>(null);
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const [nav, setNav] = useState<NavSection>("all");
  const prevNavRef = useRef<NavSection>(nav);
  const ensuredAgentsRef = useRef(false);
  const [updateBannerDismissed, setUpdateBannerDismissed] = useState(false);
  const [migrationFrozen, setMigrationFrozen] = useState(false);
  const [confirmResumeFreezeOpen, setConfirmResumeFreezeOpen] = useState(false);
  const [confirmQuitOpen, setConfirmQuitOpen] = useState(false);
  const [simModalOpen, setSimModalOpen] = useState(false);
  const [importBackupOpen, setImportBackupOpen] = useState(false);
  const backupRestoredRef = useRef(false);
  const [onboardingOpen, setOnboardingOpen] = useState(false);
  const [onboardingExiting, setOnboardingExiting] = useState(false);
  const [workspaceRevealing, setWorkspaceRevealing] = useState(false);
  const onboardingCheckedRef = useRef(false);
  const onboardingExitTimerRef = useRef<number | null>(null);
  const workspaceRevealTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (onboardingExitTimerRef.current !== null) {
        window.clearTimeout(onboardingExitTimerRef.current);
      }
      if (workspaceRevealTimerRef.current !== null) {
        window.clearTimeout(workspaceRevealTimerRef.current);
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
    if (isInitializing || onboardingCheckedRef.current) return;
    onboardingCheckedRef.current = true;
    const hasAccounts = accounts.length > 0;
    const hasBoundAgents = agentBindings.some((b) => b.status !== "unbound");
    if (shouldAutoOpenOnboarding({ hasAccounts, hasBoundAgents })) {
      setOnboardingOpen(true);
    }
  }, [isInitializing, accounts.length, agentBindings]);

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
    } catch {
      // ignore plugin list errors
    }
  }, [isTauriRuntime]);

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
  const viewModeGroupRef = useRef<HTMLDivElement | null>(null);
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

  // 订阅插件目录：启停/排序变化后工具列表立即重算，而不是等适配器重新拉取。
  const pluginCatalog = usePluginCatalog();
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
  useEffect(() => {
    if (!isTauriRuntime) return;
    const tick = () => {
      if (typeof document !== "undefined" && document.visibilityState !== "visible") return;
      probeClientsThrottled();
    };
    const timer = window.setInterval(tick, CLIENT_STATUS_POLL_MS);
    const onVisible = () => {
      if (document.visibilityState === "visible") tick();
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [isTauriRuntime, probeClientsThrottled]);

  const isAccountSection =
    nav !== "pools" &&
    nav !== "agents" &&
    nav !== "routing" &&
    nav !== "logs" &&
    nav !== "settings" &&
    !isApiAssetsSection;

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
        acc.latestQuota?.planName ?? "",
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

  useEffect(() => {
    setSelectedLogIds([]);
    setConfirmLogAction(null);
    mainScrollRef.current?.scrollTo({ top: 0 });
  }, [logScope, nav]);

  const filteredLogs = useMemo(() => {
    if (nav !== "logs") return [];
    const q = logSearch.trim().toLowerCase();
    return logs.filter((log) => {
      if (logToolFilter !== "all" && log.toolId !== logToolFilter) return false;
      if (logActionFilter !== "all" && log.actionType !== logActionFilter) return false;
      if (logResultFilter !== "all" && log.resultStatus !== logResultFilter) return false;
      if (!q) return true;
      const toolName = getToolBrandMeta(log.toolId, adapters).name;
      return [log.messageSanitized, toolName, log.toolId, log.errorCode ?? ""]
        .join(" ")
        .toLowerCase()
        .includes(q);
    });
  }, [nav, logs, logToolFilter, logActionFilter, logResultFilter, logSearch, adapters]);

  useEffect(() => {
    if (nav !== "logs") return;
    const validIds = new Set(filteredLogs.map((l) => l.id));
    setSelectedLogIds((prev) => {
      const valid = prev.filter((id) => validIds.has(id));
      return valid.length === prev.length ? prev : valid;
    });
  }, [nav, filteredLogs]);

  // 全局桌面快捷键：Cmd/Ctrl+K 命令面板，/ 聚焦列表搜索，Cmd/Ctrl+, 打开设置，Cmd/Ctrl+1~5 切换主工作区
  useEffect(() => {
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
  }, []);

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

  const toggleSelectLog = (id: number) => {
    setSelectedLogIds((prev) =>
      prev.includes(id) ? prev.filter((item) => item !== id) : [...prev, id]
    );
  };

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
            ? `${formatQuotaNumber(q.remaining ?? 0)} ${q.unit}`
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

  // 主视图切换编排：与 6 个惰性保活分区共用同一标识，
  // 切走只隐藏、不卸载，切回瞬切并恢复各自滚动位置。
  const viewKey = isAccountSection
    ? "accounts"
    : isApiAssetsSection
      ? "api_assets"
      : nav === "pools"
        ? "agents"
        : nav;

  const [visitedViews, setVisitedViews] = useState<ReadonlySet<string>>(() => new Set(["accounts"]));
  useEffect(() => {
    setVisitedViews((prev) => {
      if (prev.has(viewKey)) return prev;
      const next = new Set(prev);
      next.add(viewKey);
      return next;
    });
  }, [viewKey]);
  const isPaneMounted = (pane: string) => viewKey === pane || visitedViews.has(pane);

  const scrollTopByViewRef = useRef<Record<string, number>>({});
  const lastViewKeyRef = useRef<string>(viewKey);
  useEffect(() => {
    const el = mainScrollRef.current;
    const prevKey = lastViewKeyRef.current;
    if (prevKey !== viewKey) {
      if (el) {
        scrollTopByViewRef.current[prevKey] = el.scrollTop;
        el.scrollTop = scrollTopByViewRef.current[viewKey] ?? 0;
      }
      lastViewKeyRef.current = viewKey;
    }
  }, [viewKey]);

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
      <aside
        className={`relative flex h-full shrink-0 flex-col overflow-x-hidden bg-white/95 pb-3 pt-0 transition-[width,padding] duration-[200ms] ease-[var(--ease-out-fast)] dark:bg-[var(--surface-sidebar)] ${
          sidebarCollapsed ? "w-[56px] px-2" : "w-52 px-2.5"
        }`}
      >
        {/* 竖向分割线：macOS 折叠态从红绿灯下方（y=40px）起笔，避免切穿红绿灯且不被 overflow-hidden 裁掉 */}
        <span
          aria-hidden="true"
          className={`pointer-events-none absolute right-0 z-10 w-px bg-zinc-200/60 dark:bg-white/[0.06] ${
            reservesTrafficLightSpace && sidebarCollapsed ? "top-10 bottom-0" : "inset-y-0"
          }`}
        />
        {reservesTrafficLightSpace && (
          <div
            onMouseDown={onTitleBarMouseDown}
            onDoubleClick={onTitleBarDoubleClick}
            className={`h-10 shrink-0 ${sidebarCollapsed ? "-mx-2" : "-mx-2.5"}`}
          />
        )}
        <div className="flex min-h-0 flex-1 flex-col justify-between">
          {/* 精简一级侧栏：固定 6 个核心入口，支持展开与 56px 图标栏切换 */}
          <div
            className={`min-h-0 flex-1 overflow-y-auto pb-2 ${
              sidebarCollapsed ? "-mx-2 px-2" : ""
            }`}
          >
            {sidebarCollapsed ? (
              <div className="mb-3 flex flex-col items-center gap-2 pt-0.5">
                <div
                  onMouseDown={isWindows ? onTitleBarMouseDown : undefined}
                  onDoubleClick={isWindows ? onTitleBarDoubleClick : undefined}
                  className={isWindows ? "pt-2" : ""}
                >
                  <QwitchLogo size="md" bare />
                </div>
                <Tooltip
                  side="right"
                  content={t("dashboard.expandSidebar")}
                  shortcut={reservesTrafficLightSpace ? "⌘\\" : "Ctrl+\\"}
                >
                  <button
                    type="button"
                    onClick={() => setSidebarCollapsed(false)}
                    aria-label={t("dashboard.expandSidebar")}
                    className="btn-ghost flex h-8 w-8 items-center justify-center rounded-lg transition"
                  >
                    <PanelLeftOpen className="h-4 w-4" aria-hidden="true" />
                  </button>
                </Tooltip>
              </div>
            ) : (
              <div
                onMouseDown={isWindows ? onTitleBarMouseDown : undefined}
                onDoubleClick={isWindows ? onTitleBarDoubleClick : undefined}
                className={`mb-3 flex items-center justify-between gap-2 px-1.5 ${isWindows ? "pt-2.5" : ""}`}
              >
                <div className="flex min-w-0 items-center gap-2.5">
                  <QwitchLogo size="md" />
                  <div className="min-w-0">
                    <div className="text-section leading-tight font-bold tracking-tight text-zinc-950 dark:text-zinc-50">Qwitch</div>
                    <div className="truncate text-label-xs text-zinc-500 dark:text-zinc-400">
                      {t("dashboard.tagline")}
                    </div>
                  </div>
                </div>
                <button
                  type="button"
                  onClick={() => setSidebarCollapsed(true)}
                  title={`${t("dashboard.collapseSidebar")} (${reservesTrafficLightSpace ? "⌘\\" : "Ctrl+\\"})`}
                  aria-label={t("dashboard.collapseSidebar")}
                  className="btn-ghost flex h-7 w-7 shrink-0 items-center justify-center rounded-lg transition"
                >
                  <PanelLeftClose className="h-3.5 w-3.5" aria-hidden="true" />
                </button>
              </div>
            )}

            {sidebarCollapsed ? (
              <Tooltip
                side="right"
                content={t("dashboard.quickSearch")}
                shortcut={reservesTrafficLightSpace ? "⌘K" : "Ctrl K"}
              >
                <button
                  type="button"
                  onClick={() => setPaletteOpen(true)}
                  aria-label={t("dashboard.openPaletteAria")}
                  className="btn-ghost mx-auto mb-3 flex h-8 w-8 items-center justify-center rounded-lg transition"
                >
                  <Search className="h-3.5 w-3.5" aria-hidden="true" />
                </button>
              </Tooltip>
            ) : (
              <button
                type="button"
                onClick={() => setPaletteOpen(true)}
                aria-label={t("dashboard.openPaletteAria")}
                className="mb-3.5 flex w-full items-center justify-between gap-2 rounded-lg bg-zinc-900/[0.04] px-2.5 py-1.5 text-xs text-zinc-500 ring-1 ring-transparent transition-[background-color,color,box-shadow] duration-150 hover:bg-zinc-900/[0.07] hover:text-zinc-800 dark:bg-white/[0.045] dark:text-zinc-400 dark:hover:bg-white/[0.08] dark:hover:text-zinc-200"
              >
                <span className="flex min-w-0 items-center gap-1.5">
                  <Search className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  <span className="truncate">{t("dashboard.quickSearch")}</span>
                </span>
                <kbd className="shrink-0 rounded bg-white/80 px-1.5 py-0.5 font-mono text-label-xs leading-none text-zinc-400 shadow-2xs dark:bg-white/[0.08] dark:text-zinc-400">
                  {reservesTrafficLightSpace ? "⌘K" : "Ctrl K"}
                </kbd>
              </button>
            )}

            <div>
              {!sidebarCollapsed && (
                <div className="mb-1.5 px-1.5 text-label-xs font-semibold tracking-wider text-zinc-500 uppercase dark:text-zinc-400">
                  {t("dashboard.groupWorkspace")}
                </div>
              )}
              <nav aria-label={t("dashboard.navMainAria")} className="space-y-1">
                <Tooltip
                  disabled={!sidebarCollapsed}
                  side="right"
                  content={t("dashboard.navSubscriptions")}
                  subtitle={`${isInitializing ? "—" : subscriptionAccounts.length}`}
                >
                  <button
                    type="button"
                    onClick={() => {
                      setHighlightAgentId(null);
                      setNav("all");
                    }}
                    aria-current={nav === "all" ? "page" : undefined}
                    aria-label={sidebarCollapsed ? t("dashboard.navSubscriptions") : undefined}
                    className={`nav-item ${isAccountSection ? "nav-item-active" : ""} ${
                      sidebarCollapsed ? "nav-item-rail" : ""
                    }`}
                  >
                  {sidebarCollapsed ? (
                    <ShieldCheck className="h-4 w-4 shrink-0" aria-hidden="true" />
                  ) : (
                    <>
                      <span className="flex min-w-0 items-center gap-2">
                        <ShieldCheck className="h-4 w-4 shrink-0" aria-hidden="true" />
                        <span className="truncate">{t("dashboard.navSubscriptions")}</span>
                      </span>
                      <span
                        className={`shrink-0 pr-0.5 text-xs tabular-nums ${
                          isAccountSection
                            ? "font-semibold text-brand-700 dark:text-brand-300"
                            : "text-zinc-400 dark:text-zinc-500"
                        }`}
                      >
                        {isInitializing ? "—" : subscriptionAccounts.length}
                      </span>
                    </>
                  )}
                  </button>
                </Tooltip>

                <Tooltip
                  disabled={!sidebarCollapsed}
                  side="right"
                  content={t("dashboard.navApiAssets")}
                  subtitle={`${isInitializing ? "—" : apiKeyCount}`}
                >
                  <button
                    type="button"
                    onClick={() => {
                      setHighlightAgentId(null);
                      setApiCreateSeq(0);
                      setNav("api_assets");
                    }}
                    aria-current={nav === "api_assets" ? "page" : undefined}
                    aria-label={sidebarCollapsed ? t("dashboard.navApiAssets") : undefined}
                    className={`nav-item ${isApiAssetsSection ? "nav-item-active" : ""} ${
                      sidebarCollapsed ? "nav-item-rail" : ""
                    }`}
                  >
                  {sidebarCollapsed ? (
                    <KeyRound className="h-4 w-4 shrink-0" aria-hidden="true" />
                  ) : (
                    <>
                      <span className="flex min-w-0 items-center gap-2">
                        <KeyRound className="h-4 w-4 shrink-0" aria-hidden="true" />
                        <span className="truncate">{t("dashboard.navApiAssets")}</span>
                      </span>
                      <span
                        className={`shrink-0 pr-0.5 text-xs tabular-nums ${
                          isApiAssetsSection
                            ? "font-semibold text-brand-700 dark:text-brand-300"
                            : "text-zinc-400 dark:text-zinc-500"
                        }`}
                      >
                        {isInitializing ? "—" : apiKeyCount}
                      </span>
                    </>
                  )}
                  </button>
                </Tooltip>

                <Tooltip
                  disabled={!sidebarCollapsed}
                  side="right"
                  content={t("dashboard.navAgents")}
                  subtitle={isInitializing ? "—" : `${boundAgentCount}/${visibleAgentBindings.length}`}
                  statusDotClass={driftedAgentCount > 0 ? "bg-amber-500" : undefined}
                >
                  <button
                    type="button"
                    onClick={() => {
                      setHighlightAgentId(null);
                      setNav("agents");
                    }}
                    aria-current={nav === "agents" || nav === "pools" ? "page" : undefined}
                    aria-label={sidebarCollapsed ? t("dashboard.navAgents") : undefined}
                    className={`nav-item ${nav === "agents" || nav === "pools" ? "nav-item-active" : ""} ${
                      sidebarCollapsed ? "nav-item-rail" : ""
                    }`}
                  >
                  {sidebarCollapsed ? (
                    <>
                      <Link2 className="h-4 w-4 shrink-0" aria-hidden="true" />
                      {driftedAgentCount > 0 && (
                        <span
                          aria-hidden="true"
                          className="absolute top-1.5 right-1.5 h-1.5 w-1.5 rounded-full bg-amber-500"
                        />
                      )}
                    </>
                  ) : (
                    <>
                      <span className="flex min-w-0 items-center gap-2">
                        <Link2 className="h-4 w-4 shrink-0" aria-hidden="true" />
                        <span className="truncate">{t("dashboard.navAgents")}</span>
                      </span>
                      <span className="flex shrink-0 items-center gap-1.5 pr-0.5 text-xs tabular-nums">
                        {driftedAgentCount > 0 && (
                          <span className="h-1.5 w-1.5 rounded-full bg-amber-500" aria-hidden="true" />
                        )}
                        <span
                          className={
                            driftedAgentCount > 0
                              ? "font-semibold text-amber-700 dark:text-amber-300"
                              : nav === "agents" || nav === "pools"
                                ? "font-semibold text-brand-700 dark:text-brand-300"
                                : "text-zinc-400 dark:text-zinc-500"
                          }
                        >
                          {isInitializing ? "—" : `${boundAgentCount}/${visibleAgentBindings.length}`}
                        </span>
                      </span>
                    </>
                  )}
                  </button>
                </Tooltip>

                <Tooltip
                  disabled={!sidebarCollapsed}
                  side="right"
                  content={t("dashboard.navRouting")}
                  subtitle={`${traces.length}`}
                >
                  <button
                    type="button"
                    onClick={() => {
                      setHighlightAgentId(null);
                      setNav("routing");
                    }}
                    aria-current={nav === "routing" ? "page" : undefined}
                    aria-label={sidebarCollapsed ? t("dashboard.navRouting") : undefined}
                    className={`nav-item ${nav === "routing" ? "nav-item-active" : ""} ${
                      sidebarCollapsed ? "nav-item-rail" : ""
                    }`}
                  >
                  {sidebarCollapsed ? (
                    <Radio className="h-4 w-4 shrink-0" aria-hidden="true" />
                  ) : (
                    <>
                      <span className="flex min-w-0 items-center gap-2">
                        <Radio className="h-4 w-4 shrink-0" aria-hidden="true" />
                        <span className="truncate">{t("dashboard.navRouting")}</span>
                      </span>
                      <span
                        className={`shrink-0 pr-0.5 text-xs tabular-nums ${
                          nav === "routing"
                            ? "font-semibold text-brand-700 dark:text-brand-300"
                            : "text-zinc-400 dark:text-zinc-500"
                        }`}
                      >
                        {traces.length}
                      </span>
                    </>
                  )}
                  </button>
                </Tooltip>
              </nav>
            </div>
          </div>
        </div>

        <div className={sidebarCollapsed ? "shrink-0 pt-1" : "shrink-0 pt-3"}>
          {sidebarCollapsed ? (
            <div className="mx-2 mb-2 h-px bg-zinc-200/70 dark:bg-white/[0.06]" />
          ) : (
            <div className="mb-1.5 px-1.5 text-label-xs font-semibold tracking-wider text-zinc-500 uppercase dark:text-zinc-400">
              {t("dashboard.groupSystem")}
            </div>
          )}
          <nav aria-label={t("dashboard.navSystemAria")} className="space-y-1">
            <Tooltip
              disabled={!sidebarCollapsed}
              side="right"
              content={t("dashboard.navLogs")}
              subtitle={`${logStats.activeCount}`}
            >
              <button
                type="button"
                onClick={() => setNav("logs")}
                aria-current={nav === "logs" ? "page" : undefined}
                aria-label={sidebarCollapsed ? t("dashboard.navLogs") : undefined}
                className={`nav-item ${nav === "logs" ? "nav-item-active" : ""} ${
                  sidebarCollapsed ? "nav-item-rail" : ""
                }`}
              >
              {sidebarCollapsed ? (
                <ScrollText className="h-4 w-4 shrink-0" aria-hidden="true" />
              ) : (
                <>
                  <span className="flex min-w-0 items-center gap-2">
                    <ScrollText className="h-4 w-4 shrink-0" aria-hidden="true" />
                    <span className="truncate">{t("dashboard.navLogs")}</span>
                  </span>
                  <span
                    className={`shrink-0 pr-0.5 text-xs tabular-nums ${
                      nav === "logs"
                        ? "font-semibold text-brand-700 dark:text-brand-300"
                        : "text-zinc-400 dark:text-zinc-500"
                    }`}
                  >
                    {logStats.activeCount}
                  </span>
                </>
              )}
              </button>
            </Tooltip>

            <Tooltip
              disabled={!sidebarCollapsed}
              side="right"
              content={t("dashboard.navSettings")}
              subtitle={
                updateInfo?.updateAvailable
                  ? `${t("update.found")} v${updateInfo.latestVersion}`
                  : undefined
              }
              statusDotClass={updateInfo?.updateAvailable ? "bg-brand-500" : undefined}
            >
              <button
                type="button"
                onClick={() => setNav("settings")}
                aria-current={nav === "settings" ? "page" : undefined}
                aria-label={sidebarCollapsed ? t("dashboard.navSettings") : undefined}
                className={`nav-item ${nav === "settings" ? "nav-item-active" : ""} ${
                  sidebarCollapsed ? "nav-item-rail" : ""
                }`}
              >
              {sidebarCollapsed ? (
                <>
                  <Settings className="h-4 w-4 shrink-0" aria-hidden="true" />
                  {updateInfo?.updateAvailable && (
                    <span
                      className="absolute top-1.5 right-1.5 h-1.5 w-1.5 rounded-full bg-brand-500"
                      title={`${t("update.found")} v${updateInfo.latestVersion}`}
                      aria-label={`${t("update.found")} v${updateInfo.latestVersion}`}
                    />
                  )}
                </>
              ) : (
                <>
                  <span className="flex min-w-0 items-center gap-2">
                    <Settings className="h-4 w-4 shrink-0" aria-hidden="true" />
                    <span className="truncate">{t("dashboard.navSettings")}</span>
                  </span>
                  {updateInfo?.updateAvailable && (
                    <span
                      className="ml-auto h-1.5 w-1.5 shrink-0 rounded-full bg-brand-500"
                      title={`${t("update.found")} v${updateInfo.latestVersion}`}
                      aria-label={`${t("update.found")} v${updateInfo.latestVersion}`}
                    />
                  )}
                </>
              )}
              </button>
            </Tooltip>
          </nav>
        </div>

        <div className="mt-2 space-y-2 border-t border-zinc-200/60 pt-3 dark:border-white/[0.06]">
          {sidebarCollapsed ? (
            <div className="flex flex-col items-center gap-1.5">
              <Tooltip
                side="right"
                content={gateway.running ? t("dashboard.gatewayRunning") : t("dashboard.gatewayStopped")}
                subtitle={`${gateway.host}:${gateway.port}`}
                statusDotClass={gateway.running ? "bg-emerald-500" : "bg-zinc-400"}
              >
                <button
                  type="button"
                  onClick={() => void toggleGateway()}
                  disabled={gatewayBusy}
                  aria-busy={gatewayBusy}
                  aria-label={gateway.running ? t("dashboard.stopGateway") : t("dashboard.startGateway")}
                  className={`relative mx-auto flex h-9 w-9 items-center justify-center rounded-xl transition ${
                    gateway.running
                      ? "text-zinc-500 hover:bg-rose-500/15 hover:text-rose-600 dark:text-zinc-300 dark:hover:bg-rose-500/20 dark:hover:text-rose-300"
                      : "bg-brand-700 text-white shadow-sm hover:bg-brand-800 dark:bg-brand-400 dark:text-zinc-950 dark:hover:bg-brand-300"
                  }`}
                >
                  {gatewayBusy ? (
                    <Loader2 className="h-4 w-4 animate-spin" aria-hidden="true" />
                  ) : (
                    <Power className="h-4 w-4" aria-hidden="true" />
                  )}
                  {gateway.running && (
                    <span
                      aria-hidden="true"
                      className="absolute top-1.5 right-1.5 h-1.5 w-1.5 rounded-full bg-emerald-500 ring-2 ring-white dark:ring-[#111216]"
                    />
                  )}
                </button>
              </Tooltip>

              {hasUpdate && (
                <Tooltip
                  side="right"
                  content={`${t("dashboard.updateAvailableShort")} v${updateInfo?.latestVersion}`}
                  statusDotClass="bg-amber-500"
                >
                  <button
                    type="button"
                    onClick={() => void runUpdatePrimaryAction()}
                    disabled={updateInstalling}
                    aria-label={updatePrimaryLabel}
                    className="relative mx-auto flex h-9 w-9 items-center justify-center rounded-xl tone-brand tone-interactive ring-1 ring-brand-500/25 transition disabled:opacity-60 dark:ring-brand-400/30"
                  >
                    {updateInstalling ? (
                      <Loader2 className="h-4 w-4 animate-spin" aria-hidden="true" />
                    ) : (
                      <Download className="h-4 w-4" aria-hidden="true" />
                    )}
                    {/* 折叠态没有文字说明，用一个琥珀点明确提示"有新版本" */}
                    {!updateInstalling && (
                      <span
                        aria-hidden="true"
                        className="absolute top-1.5 right-1.5 h-1.5 w-1.5 rounded-full bg-amber-500 ring-2 ring-white dark:ring-[#111216]"
                      />
                    )}
                  </button>
                </Tooltip>
              )}

              <Tooltip side="right" content={t("common.toggleTheme")}>
                <button
                  type="button"
                  onClick={toggleTheme}
                  aria-label={t("common.toggleThemeAria")}
                  className="mx-auto flex h-9 w-9 items-center justify-center rounded-xl text-zinc-500 transition hover:bg-zinc-900/[0.05] hover:text-zinc-900 dark:text-zinc-400 dark:hover:bg-white/[0.06] dark:hover:text-zinc-100"
                >
                  {theme === "dark" ? (
                    <Sun className="h-4 w-4" aria-hidden="true" />
                  ) : (
                    <Moon className="h-4 w-4" aria-hidden="true" />
                  )}
                </button>
              </Tooltip>
            </div>
          ) : (
            <>
              {/* 本地网关快捷启停控制：精密仪表盘形态（脉动指示灯 + 端口/Agent 遥测副标） */}
              <div className="flex items-center justify-between gap-2 rounded-xl border border-zinc-200/60 bg-zinc-900/[0.03] px-2.5 py-2 text-xs transition-colors hover:border-zinc-300/70 hover:bg-zinc-900/[0.05] dark:border-white/[0.06] dark:bg-white/[0.03] dark:hover:border-white/[0.1] dark:hover:bg-white/[0.055]">
                <button
                  type="button"
                  onClick={() => setNav("agents")}
                  title={`${gateway.host}:${gateway.port}`}
                  className="flex min-w-0 items-center gap-2 text-left font-medium text-zinc-700 hover:text-zinc-950 dark:text-zinc-200 dark:hover:text-white"
                >
                  <span
                    aria-hidden="true"
                    className={`h-2 w-2 shrink-0 rounded-full ${
                      gateway.running
                        ? "qwt-pulse-dot bg-emerald-500"
                        : "bg-zinc-400"
                    }`}
                  />
                  <span className="min-w-0">
                    <span className="block truncate leading-tight">
                      {gateway.running ? t("dashboard.gatewayRunning") : t("dashboard.gatewayStopped")}
                    </span>
                    <span className="mt-0.5 block truncate font-mono text-[10px] font-normal leading-none text-zinc-400 dark:text-zinc-500">
                      :{gateway.port} · {boundAgentCount} Agent
                    </span>
                  </span>
                </button>
                <button
                  type="button"
                  onClick={() => void toggleGateway()}
                  disabled={gatewayBusy}
                  aria-busy={gatewayBusy}
                  aria-label={gateway.running ? t("dashboard.stopGateway") : t("dashboard.startGateway")}
                  className={`btn btn-xs shrink-0 ${
                    gateway.running
                      ? "bg-transparent text-zinc-500 hover:bg-rose-500/12 hover:text-rose-700 dark:text-zinc-400 dark:hover:bg-rose-500/18 dark:hover:text-rose-300"
                      : "btn-primary"
                  }`}
                >
                  {gatewayBusy ? (
                    <Loader2 className="h-3 w-3 shrink-0 animate-spin" aria-hidden="true" />
                  ) : (
                    <Power className="h-3 w-3 shrink-0" aria-hidden="true" />
                  )}
                  {gatewayBusy
                    ? t("common.processing")
                    : gateway.running
                      ? t("dashboard.gatewayStop")
                      : t("dashboard.gatewayStart")}
                </button>
              </div>

              {/* 精简版本与加密库底栏 */}
              {hasUpdate ? (
                <div className="rounded-xl border border-brand-500/30 bg-brand-500/[0.06] p-2 text-label-xs dark:border-brand-400/25 dark:bg-brand-400/[0.08]">
                  <div className="flex items-center justify-between gap-1.5">
                    <button
                      type="button"
                      onClick={() => setNav("settings")}
                      className="truncate font-medium text-brand-800 hover:underline dark:text-brand-200"
                    >
                      {t("dashboard.updateAvailableShort")}
                    </button>
                    <button
                      type="button"
                      onClick={() => void runUpdatePrimaryAction()}
                      disabled={updateInstalling}
                      title={updatePrimaryLabel}
                      aria-label={updatePrimaryLabel}
                      className="inline-flex shrink-0 items-center gap-1 rounded-md bg-brand-700 px-1.5 py-0.5 font-mono text-label-xs font-semibold text-white transition hover:bg-brand-800 disabled:opacity-60 dark:bg-brand-400 dark:text-zinc-950"
                    >
                      {updateInstalling ? (
                        <Loader2 className="h-2.5 w-2.5 animate-spin" aria-hidden="true" />
                      ) : (
                        <Download className="h-2.5 w-2.5" aria-hidden="true" />
                      )}
                      v{updateInfo?.latestVersion}
                    </button>
                  </div>
                </div>
              ) : null}

              <div className="flex items-center justify-between gap-2 px-1.5 text-label-xs text-zinc-500 dark:text-zinc-400">
                <span
                  className="flex shrink-0 items-center gap-1 whitespace-nowrap"
                  title={t("dashboard.encryptionLocalFirst", {
                    closeAction:
                      appSettings.closeToTray !== false
                        ? t("dashboard.closeToTrayHide")
                        : t("dashboard.closeToTrayQuit"),
                  })}
                >
                  <Lock className="h-3 w-3 text-emerald-600 dark:text-emerald-400" aria-hidden="true" />
                  <span className="font-mono">v{__APP_VERSION__}</span>
                </span>
                <div className="flex shrink-0 items-center gap-1">
                  <button
                    type="button"
                    onClick={toggleTheme}
                    title={t("common.toggleTheme")}
                    aria-label={t("common.toggleThemeAria")}
                    className="inline-flex h-6 w-6 items-center justify-center rounded-md text-zinc-500 transition hover:bg-zinc-100 hover:text-zinc-900 dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
                  >
                    {theme === "dark" ? (
                      <Sun className="h-3.5 w-3.5" aria-hidden="true" />
                    ) : (
                      <Moon className="h-3.5 w-3.5" aria-hidden="true" />
                    )}
                  </button>
                  <span
                    aria-hidden="true"
                    className="mx-0.5 h-3 w-px bg-zinc-200/80 dark:bg-white/10"
                  />
                  <button
                    type="button"
                    onClick={() => {
                      if (gateway.running || batchProgress?.running) {
                        setConfirmQuitOpen(true);
                      } else {
                        void quitApp();
                      }
                    }}
                    title={t("dashboard.quit")}
                    aria-label={t("dashboard.quit")}
                    className="inline-flex h-6 shrink-0 items-center gap-1 whitespace-nowrap rounded-md px-1.5 text-label-xs font-medium text-zinc-500 transition hover:bg-rose-500/10 hover:text-rose-600 dark:text-zinc-400 dark:hover:bg-rose-500/15 dark:hover:text-rose-300"
                  >
                    <LogOut className="h-3 w-3 shrink-0" aria-hidden="true" />
                    {t("dashboard.quitShort")}
                  </button>
                </div>
              </div>
            </>
          )}
        </div>
      </aside>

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

          {batchProgress?.running && (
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
          )}
        </header>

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
              <div className="sticky top-0 z-10 space-y-2 border-b border-zinc-200/60 bg-[var(--surface-canvas)] px-4 py-2 dark:border-white/[0.06]">
                {(isInitializing || showFilterToolbar || Boolean(activeToolFilter) || sidebarTools.length > 0) && (
                  <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
                    <ToolScopeDropdown
                      loading={isInitializing}
                      tools={sidebarTools}
                      activeToolId={activeToolFilter}
                      activeToolName={activeToolMeta?.name}
                      activeToolCount={scopedStats.total}
                      totalCount={subscriptionAccounts.length}
                      accountCountByTool={accountCountByTool}
                      clientStatuses={clientStatuses}
                      onSelect={(id) => {
                        setHighlightAgentId(null);
                        setNav(id);
                      }}
                    />

                    {showFilterToolbar && (
                      <>
                        <div className="relative min-w-[180px] flex-1 max-w-xs">
                          <Search
                            className="pointer-events-none absolute top-1/2 left-2.5 h-3.5 w-3.5 -translate-y-1/2 text-zinc-400 dark:text-zinc-500"
                            aria-hidden="true"
                          />
                          <input
                            ref={searchInputRef}
                            type="text"
                            value={searchQuery}
                            onChange={(e) => setSearchQuery(e.target.value)}
                            placeholder={t("dashboard.searchPlaceholder")}
                            aria-label={t("dashboard.searchAria")}
                            className="field-input w-full py-1 pr-10 pl-8"
                          />
                          {searchQuery ? (
                            <button
                              type="button"
                              onClick={() => setSearchQuery("")}
                              aria-label={t("common.clearSearch")}
                              className="absolute top-1/2 right-2 -translate-y-1/2 rounded p-1 text-zinc-500 transition hover:bg-zinc-200/70 hover:text-zinc-800 dark:text-zinc-400 dark:hover:bg-zinc-700 dark:hover:text-zinc-200"
                            >
                              <X className="h-3 w-3" aria-hidden="true" />
                            </button>
                          ) : (
                            <kbd
                              aria-hidden="true"
                              className="pointer-events-none absolute top-1/2 right-2 -translate-y-1/2 rounded border border-zinc-200 bg-zinc-50 px-1.5 py-0.5 font-mono text-label-xs leading-none text-zinc-400 dark:border-zinc-700 dark:bg-zinc-800 dark:text-zinc-500"
                            >
                              /
                            </kbd>
                          )}
                        </div>

                        {viewMode === "ledger" && (
                          <button
                            type="button"
                            onClick={() =>
                              setLedgerSort((prev) => {
                                const order: LedgerSortKey[] = ["risk", "quota-asc", "quota-desc", "recent"];
                                return order[(order.indexOf(prev) + 1) % order.length];
                              })
                            }
                            title={t("dashboard.sortTitle")}
                            className="inline-flex shrink-0 items-center gap-1 rounded-lg px-2 py-1 text-label-xs font-medium text-zinc-600 transition hover:bg-zinc-900/[0.05] hover:text-zinc-900 dark:text-zinc-300 dark:hover:bg-white/[0.06] dark:hover:text-zinc-50"
                          >
                            <ArrowUpDown className="h-3 w-3 shrink-0" aria-hidden="true" />
                            {getLedgerSortLabel(ledgerSort)}
                          </button>
                        )}

                        {/* 视图切换：台账为默认，卡片两档保留给需要富信息的场景。
                            状态筛选已收敛到下方指标条，此处不再重复第二套胶囊。 */}
                        <div
                          ref={viewModeGroupRef}
                          role="group"
                          aria-label={t("dashboard.viewGrouped")}
                          className="relative ml-auto inline-flex shrink-0 rounded-lg bg-zinc-200/65 p-0.5 dark:bg-white/[0.06]"
                        >
                          {viewModeIndicator.ready && (
                            <span
                              aria-hidden="true"
                              className="slide-indicator rounded-md bg-white shadow-2xs dark:bg-zinc-800"
                              style={
                                {
                                  top: 2,
                                  bottom: 2,
                                  "--slide-w": `${viewModeIndicator.width}px`,
                                  "--slide-x": `${viewModeIndicator.left - 2}px`,
                                } as React.CSSProperties
                              }
                            />
                          )}
                          {(
                            nav === "all"
                              ? ([
                                  { id: "grouped", label: t("dashboard.viewGrouped"), icon: LayoutList },
                                  { id: "ledger", label: t("dashboard.viewLedger"), icon: Table2 },
                                  { id: "flat", label: t("dashboard.viewFlat"), icon: LayoutGrid },
                                ] as const)
                              : ([
                                  { id: "flat", label: t("dashboard.viewCard"), icon: LayoutGrid },
                                  { id: "ledger", label: t("dashboard.viewLedger"), icon: Table2 },
                                ] as const)
                          ).map((v) => {
                            // 工具作用域下 grouped 会回落成 flat，这里按真实渲染结果标注选中态
                            const active = shownViewMode === v.id;
                            return (
                              <button
                                key={v.id}
                                type="button"
                                data-tab-key={v.id}
                                aria-pressed={active}
                                onClick={() => setViewMode(v.id)}
                                className={`relative z-[1] inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-label-xs font-medium transition-colors ${
                                  active
                                    ? "text-zinc-900 dark:text-zinc-100"
                                    : "text-zinc-500 hover:text-zinc-800 dark:text-zinc-400 dark:hover:text-zinc-100"
                                }`}
                              >
                                <v.icon className="h-3 w-3 shrink-0" aria-hidden="true" />
                                {v.label}
                              </button>
                            );
                          })}
                        </div>
                      </>
                    )}
                  </div>
                )}
                {/* 指标条即状态筛选：随吸顶区一起固定，滚动时始终可切换作用域。
                    它曾经在内容流里，滚一屏就消失，用户要滚回顶部才能改筛选。 */}
              {/* 紧凑单行指标条：4 项指标收敛为一体式分层条带，去掉独立卡片阴影，保留底部指示线 */}
              <section
                aria-label={t("dashboard.scopeMetricsAria")}
                className="grid grid-cols-2 divide-y divide-zinc-900/[0.06] overflow-hidden rounded-xl border border-zinc-900/[0.06] bg-white/80 @3xl:grid-cols-4 @3xl:divide-x @3xl:divide-y-0 dark:divide-white/[0.06] dark:border-white/[0.06] dark:bg-white/[0.025]"
              >
                <button
                  type="button"
                  onClick={() => setStatusFilter("all")}
                  aria-pressed={statusFilter === "all"}
                  title={t("dashboard.kpiAllTitle")}
                  className={`relative flex min-w-0 items-center justify-between gap-2 px-3 py-2 text-left transition-colors ${
                    statusFilter === "all"
                      ? "bg-brand-500/[0.055] after:absolute after:inset-x-3 after:bottom-0 after:h-[2px] after:rounded-full after:bg-brand-500 dark:bg-brand-400/[0.07]"
                      : "hover:bg-zinc-900/[0.025] dark:hover:bg-white/[0.03]"
                  }`}
                >
                  <div className="flex min-w-0 items-center gap-1.5">
                    <Layers
                      className="h-3.5 w-3.5 shrink-0 text-brand-600 dark:text-brand-400"
                      aria-hidden="true"
                    />
                    <span className="truncate text-xs font-medium text-zinc-600 dark:text-zinc-400">
                      {activeToolMeta ? `${activeToolMeta.name}` : t("dashboard.kpiAll")}
                    </span>
                  </div>
                  <div className="flex shrink-0 items-baseline gap-0.5">
                    <MetricValue
                      value={scopedStats.total}
                      className="text-sm leading-none font-semibold tracking-tight tabular-nums text-zinc-900 dark:text-zinc-50"
                    />
                    {t("dashboard.kpiUnitCount") && (
                      <span className="text-label-xs text-zinc-500 dark:text-zinc-400">
                        {t("dashboard.kpiUnitCount")}
                      </span>
                    )}
                  </div>
                </button>

                <button
                  type="button"
                  onClick={() =>
                    setStatusFilter((prev) => (prev === "active_client" ? "all" : "active_client"))
                  }
                  aria-pressed={statusFilter === "active_client"}
                  title={t("dashboard.kpiMountedTitle")}
                  className={`relative flex min-w-0 items-center justify-between gap-2 px-3 py-2 text-left transition-colors ${
                    statusFilter === "active_client"
                      ? "bg-brand-500/[0.055] after:absolute after:inset-x-3 after:bottom-0 after:h-[2px] after:rounded-full after:bg-brand-500 dark:bg-brand-400/[0.07]"
                      : "hover:bg-zinc-900/[0.025] dark:hover:bg-white/[0.03]"
                  }`}
                >
                  <div className="flex min-w-0 items-center gap-1.5">
                    <MonitorCheck
                      className="h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400"
                      aria-hidden="true"
                    />
                    <span className="truncate text-xs font-medium text-zinc-600 dark:text-zinc-400">
                      {t("dashboard.kpiMounted")}
                    </span>
                  </div>
                  <div className="flex shrink-0 items-baseline gap-1.5">
                    <span className="text-sm leading-none font-semibold tabular-nums text-zinc-900 dark:text-zinc-50">
                      <MetricValue value={scopedStats.activeClientsCount} />
                      <span className="text-label-xs font-normal text-zinc-400 dark:text-zinc-500">
                        /{scopedStats.scopeToolCapacity}
                      </span>
                    </span>
                    <span
                      className={`shrink-0 whitespace-nowrap text-label-xs font-medium ${
                        scopedStats.total > 0 && scopedStats.runningClientsCount > 0
                          ? "text-emerald-700 dark:text-emerald-300"
                          : "text-zinc-500 dark:text-zinc-400"
                      }`}
                    >
                      {scopedStats.total === 0
                        ? t("dashboard.kpiNone")
                        : scopedStats.runningClientsCount > 0
                          ? t("dashboard.kpiRunning")
                          : t("dashboard.kpiIdle")}
                    </span>
                  </div>
                </button>

                <button
                  type="button"
                  onClick={() =>
                    setStatusFilter((prev) => (prev === "claimable" ? "all" : "claimable"))
                  }
                  aria-pressed={statusFilter === "claimable"}
                  title={t("dashboard.kpiClaimableTitle")}
                  className={`relative flex min-w-0 items-center justify-between gap-2 px-3 py-2 text-left transition-colors ${
                    statusFilter === "claimable"
                      ? "bg-brand-500/[0.055] after:absolute after:inset-x-3 after:bottom-0 after:h-[2px] after:rounded-full after:bg-brand-500 dark:bg-brand-400/[0.07]"
                      : "hover:bg-zinc-900/[0.025] dark:hover:bg-white/[0.03]"
                  }`}
                >
                  <div className="flex min-w-0 items-center gap-1.5">
                    <CheckCircle2
                      className="h-3.5 w-3.5 shrink-0 text-sky-600 dark:text-sky-400"
                      aria-hidden="true"
                    />
                    <span className="truncate text-xs font-medium text-zinc-600 dark:text-zinc-400">
                      {t("dashboard.kpiClaimable")}
                    </span>
                  </div>
                  <div className="flex shrink-0 items-baseline gap-1.5">
                    <MetricValue
                      value={scopedStats.claimableCount}
                      className="text-sm leading-none font-semibold tabular-nums text-zinc-900 dark:text-zinc-50"
                    />
                    <span
                      className={`shrink-0 whitespace-nowrap text-label-xs font-medium ${
                        scopedStats.claimableCount > 0
                          ? "text-sky-700 dark:text-sky-300"
                          : scopedStats.unclaimedAuthMissingCount > 0
                            ? "text-amber-700 dark:text-amber-300"
                            : scopedStats.allClaimed
                              ? "text-emerald-700 dark:text-emerald-300"
                              : "text-zinc-500 dark:text-zinc-400"
                      }`}
                    >
                      {scopedStats.unclaimedAuthMissingCount > 0 &&
                      scopedStats.eligibleClaimTotal === 0
                        ? t("dashboard.kpiAuthRequired")
                        : scopedStats.eligibleClaimTotal > 0
                          ? t("dashboard.kpiClaimedProgress", {
                              claimed: scopedStats.claimedCount,
                              total: scopedStats.eligibleClaimTotal,
                            })
                          : t("dashboard.kpiNoneClaimable")}
                    </span>
                  </div>
                  {scopedStats.eligibleClaimTotal > 0 && statusFilter !== "claimable" && (
                    <span
                      aria-hidden="true"
                      className="pointer-events-none absolute inset-x-3 bottom-0 h-[2px] overflow-hidden rounded-full bg-zinc-200/70 dark:bg-white/[0.07]"
                    >
                      <span
                        className={`block h-full w-full origin-left rounded-full transition-transform duration-300 ${
                          scopedStats.allClaimed
                            ? "bg-emerald-500"
                            : "bg-sky-500/80"
                        }`}
                        style={{
                          transform: `scaleX(${Math.min(
                            1,
                            scopedStats.claimedCount / scopedStats.eligibleClaimTotal
                          )})`,
                        }}
                      />
                    </span>
                  )}
                </button>

                <button
                  type="button"
                  onClick={() =>
                    setStatusFilter((prev) => (prev === "attention" ? "all" : "attention"))
                  }
                  aria-pressed={statusFilter === "attention"}
                  title={t("dashboard.kpiAttentionTitle")}
                  className={`relative flex min-w-0 items-center justify-between gap-2 px-3 py-2 text-left transition-colors ${
                    statusFilter === "attention"
                      ? "bg-brand-500/[0.055] after:absolute after:inset-x-3 after:bottom-0 after:h-[2px] after:rounded-full after:bg-brand-500 dark:bg-brand-400/[0.07]"
                      : "hover:bg-zinc-900/[0.025] dark:hover:bg-white/[0.03]"
                  }`}
                >
                  <div className="flex min-w-0 items-center gap-1.5">
                    <Activity
                      className={`h-3.5 w-3.5 shrink-0 ${
                        scopedStats.attentionCount > 0
                          ? "text-amber-600 dark:text-amber-400"
                          : "text-emerald-600 dark:text-emerald-400"
                      }`}
                      aria-hidden="true"
                    />
                    <span className="truncate text-xs font-medium text-zinc-600 dark:text-zinc-400">
                      {t("dashboard.kpiAttention")}
                    </span>
                  </div>
                  <div className="flex shrink-0 items-baseline gap-1.5">
                    <MetricValue
                      value={scopedStats.attentionCount}
                      className="text-sm leading-none font-semibold tabular-nums text-zinc-900 dark:text-zinc-50"
                    />
                    <span
                      className={`shrink-0 whitespace-nowrap text-label-xs font-medium ${
                        scopedStats.attentionCount > 0
                          ? "text-amber-700 dark:text-amber-300"
                          : "text-emerald-700 dark:text-emerald-300"
                      }`}
                    >
                      {scopedStats.attentionCount > 0
                        ? t("dashboard.kpiHealthy", { count: scopedStats.healthyCount })
                        : scopedStats.disabledCount > 0
                          ? t("dashboard.kpiDisabled", { count: scopedStats.disabledCount })
                          : t("dashboard.kpiAllHealthy")}
                    </span>
                  </div>
                </button>
              </section>
              </div>


              <div data-view-root className="space-y-3 px-4 py-3">
                {migrationFrozen && (
                  <div
                    role="status"
                    className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-amber-300 bg-amber-50 px-4 py-2.5 text-xs text-amber-950 shadow-xs dark:border-amber-500/40 dark:bg-amber-500/15 dark:text-amber-100"
                  >
                    <div className="flex items-center gap-2 font-medium">
                      <AlertTriangle className="h-4 w-4 shrink-0 text-amber-600 dark:text-amber-400" aria-hidden="true" />
                      <span>{t("backup.freezeBannerText")}</span>
                    </div>
                    <button
                      type="button"
                      onClick={() => setConfirmResumeFreezeOpen(true)}
                      className="rounded-lg bg-amber-600 px-3 py-1 text-xs font-medium text-white hover:bg-amber-500 dark:bg-amber-500 dark:text-zinc-950 dark:hover:bg-amber-400"
                    >
                      {t("backup.resumeBtn")}
                    </button>
                  </div>
                )}

                <ConfirmDialog
                  open={confirmResumeFreezeOpen}
                  title={t("backup.resumeConfirmTitle")}
                  description={t("backup.resumeConfirmDetail")}
                  confirmLabel={t("backup.resumeBtn")}
                  cancelLabel={t("common.cancel")}
                  onCancel={() => setConfirmResumeFreezeOpen(false)}
                  onConfirm={() => {
                    void (async () => {
                      try {
                        const { invoke } = await import("@tauri-apps/api/core");
                        await invoke("resume_after_migration_freeze");
                        setMigrationFrozen(false);
                        setConfirmResumeFreezeOpen(false);
                        showToast(t("backup.resumedToast"), "success");
                      } catch (err) {
                        showToast(
                          localizeBackendError(err instanceof Error ? err.message : String(err)),
                          "error"
                        );
                      }
                    })();
                  }}
                />

                <UpdateBanner
                  onOpenSettings={() => setNav("settings")}
                  dismissed={updateBannerDismissed}
                  onDismiss={() => setUpdateBannerDismissed(true)}
                />

                {/* 单个工具的模块条：进入某个工具后，分组头就没了，
                    「快捷启动 / 添加账号」也就跟着消失。把模块级操作留在
                    列表上方，和分组视图里的模块头保持一致的位置与语义。 */}
                {activeToolFilter && activeToolMeta && scopeAccounts.length > 0 && (
                  <section
                    aria-label={t("dashboard.toolModuleAria", { tool: activeToolMeta.name })}
                    className="flex flex-wrap items-center justify-between gap-2 px-0.5"
                  >
                    <div className="flex min-w-0 flex-wrap items-center gap-2">
                      <span
                        aria-hidden="true"
                        className={`h-3.5 w-[3px] shrink-0 rounded-full ${
                          clientStatuses[activeToolFilter]?.isRunning
                            ? "bg-emerald-500"
                            : "bg-zinc-300 dark:bg-zinc-700"
                        }`}
                      />
                      <ToolBrandIcon toolId={activeToolFilter} size="sm" decorative />
                      <h2 className="text-body font-semibold tracking-tight text-zinc-900 dark:text-zinc-100">
                        {activeToolMeta.name}
                      </h2>
                      <span className="text-label-xs font-medium tabular-nums text-zinc-500 dark:text-zinc-400">
                        {tn("dashboard.accountCount", scopeAccounts.length)}
                      </span>
                      <span className="text-zinc-300 dark:text-zinc-700" aria-hidden="true">
                        ·
                      </span>
                      <span
                        className={`inline-flex items-center gap-1.5 text-label-xs font-medium ${
                          clientStatuses[activeToolFilter]?.isRunning
                            ? "text-emerald-700 dark:text-emerald-400"
                            : "text-zinc-500 dark:text-zinc-400"
                        }`}
                      >
                        {resolveRunningState(clientStatuses[activeToolFilter]) === "running" && (
                          <span
                            className="h-1.5 w-1.5 rounded-full bg-emerald-500 shadow-[0_0_0_2px_rgba(16,185,129,0.2)]"
                            aria-hidden="true"
                          />
                        )}
                        {resolveRunningState(clientStatuses[activeToolFilter]) === "running"
                          ? t("dashboard.clientRunning")
                          : resolveRunningState(clientStatuses[activeToolFilter]) === "unknown"
                            ? t("dashboard.clientUnknown")
                            : t("dashboard.clientNotRunning")}
                      </span>
                      {scopeAccounts.find((a) => a.isActiveOnClient) && (
                        <span className="hidden text-label-xs text-zinc-500 sm:inline dark:text-zinc-400">
                          {t("dashboard.currentMounted", {
                            label: scopeAccounts.find((a) => a.isActiveOnClient)!.label,
                          })}
                        </span>
                      )}
                    </div>

                    <div className="flex shrink-0 items-center gap-1">
                      <button
                        type="button"
                        onClick={() => void handleLaunchToolClient(activeToolFilter)}
                        disabled={launchingToolId === activeToolFilter}
                        title={
                          clientStatuses[activeToolFilter]?.isRunning
                            ? t("dashboard.openClientAria", { name: activeToolMeta.name })
                            : t("dashboard.quickLaunchAria", { name: activeToolMeta.name })
                        }
                        aria-label={
                          clientStatuses[activeToolFilter]?.isRunning
                            ? t("dashboard.openClientAria", { name: activeToolMeta.name })
                            : t("dashboard.quickLaunchAria", { name: activeToolMeta.name })
                        }
                        className="btn btn-xs btn-ghost shrink-0 gap-1 whitespace-nowrap"
                      >
                        {launchingToolId === activeToolFilter ? (
                          <Loader2 className="h-3 w-3 shrink-0 animate-spin" aria-hidden="true" />
                        ) : (
                          <Play className="h-3 w-3 shrink-0" aria-hidden="true" />
                        )}
                        {clientStatuses[activeToolFilter]?.isRunning
                          ? t("dashboard.openClientBtn")
                          : t("dashboard.quickLaunchBtn")}
                      </button>
                      <button
                        type="button"
                        onClick={() => openImportModal(undefined, activeToolFilter)}
                        className="btn btn-xs btn-ghost shrink-0 gap-1 whitespace-nowrap"
                      >
                        <Plus className="h-3 w-3 shrink-0" aria-hidden="true" />
                        {t("dashboard.addAccountBtn")}
                      </button>
                    </div>
                  </section>
                )}

                {isInitializing && scopeAccounts.length === 0 ? (
                <div
                  role="status"
                  aria-busy="true"
                  aria-label={t("dashboard.loadingAccountsAria")}
                  className="grid gap-3.5 [grid-template-columns:repeat(auto-fill,minmax(min(300px,100%),1fr))]"
                >
                  {[0, 1, 2].map((idx) => (
                    <div
                      key={idx}
                      className="surface-card h-44 p-4"
                    >
                      <div className="flex items-center gap-3">
                        <div className="skeleton h-9 w-9 rounded-xl" />
                        <div className="flex-1 space-y-2">
                          <div className="skeleton h-3 w-24 rounded" />
                          <div className="skeleton h-4 w-36 rounded" />
                        </div>
                      </div>
                      <div className="skeleton mt-6 h-2 w-full rounded-full" />
                      <div className="mt-6 flex justify-between">
                        <div className="skeleton h-6 w-24 rounded-lg" />
                        <div className="skeleton h-6 w-20 rounded-lg" />
                      </div>
                    </div>
                  ))}
                </div>
              ) : scopeAccounts.length === 0 ? (
                <div className="qwt-dot-grid flex flex-col items-center justify-center rounded-2xl border border-dashed border-zinc-300/80 bg-white/65 px-6 py-14 text-center dark:border-zinc-700/70 dark:bg-zinc-900/35">
                  {activeToolFilter ? (
                    <ToolBrandIcon toolId={activeToolFilter} size="lg" decorative />
                  ) : (
                    <div className="flex flex-wrap items-center justify-center gap-2">
                      {visibleTools.map((t) => (
                        <ToolBrandIcon key={t.id} toolId={t.id} size="md" decorative />
                      ))}
                    </div>
                  )}
                  <h2 className="mt-4 text-sm font-semibold text-zinc-900 dark:text-zinc-100">
                    {activeToolMeta
                      ? t("dashboard.emptyToolTitle", { name: activeToolMeta.name })
                      : t("dashboard.emptyAllTitle")}
                  </h2>
                  <p className="mt-1 max-w-md text-xs leading-relaxed text-zinc-600 dark:text-zinc-400">
                    {t("dashboard.emptyDesc")}
                  </p>
                  <div className="mt-5 flex flex-wrap items-center justify-center gap-2.5">
                    <button
                      type="button"
                      onClick={() => openImportModal("local_import")}
                      className="btn btn-md btn-primary gap-1.5"
                    >
                      <HardDriveDownload className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                      {t("dashboard.emptyLocalImport")}
                    </button>
                    <button
                      type="button"
                      onClick={() => openImportModal("webview_oauth")}
                      className="btn btn-md btn-secondary gap-1.5"
                    >
                      <Globe className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                      {t("dashboard.emptyWebviewOAuth")}
                    </button>
                  </div>
                  {!activeToolFilter && accounts.length === 0 && (
                    <button
                      type="button"
                      onClick={() => setImportBackupOpen(true)}
                      className="group mt-4 inline-flex items-center gap-1.5 text-xs text-zinc-500 transition-colors hover:text-emerald-700 dark:text-zinc-400 dark:hover:text-emerald-400"
                    >
                      <Upload className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                      <span>{t("dashboard.emptyRestoreBackup")}</span>
                      <ArrowRight
                        className="h-3 w-3 transition-transform duration-150 group-hover:translate-x-0.5"
                        aria-hidden="true"
                      />
                    </button>
                  )}
                </div>
              ) : filteredAccounts.length === 0 ? (
                <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-zinc-300/80 bg-white/45 px-6 py-12 text-center dark:border-zinc-700/70 dark:bg-zinc-900/25">
                  <Search className="h-6 w-6 text-zinc-400 dark:text-zinc-600" aria-hidden="true" />
                  <h2 className="mt-3 text-sm font-medium text-zinc-800 dark:text-zinc-200">
                    {t("dashboard.noMatchTitle")}
                  </h2>
                  <p className="mt-1 text-xs text-zinc-600 dark:text-zinc-400">
                    {t("dashboard.noMatchDesc")}
                  </p>
                  <button
                    type="button"
                    onClick={() => {
                      setSearchQuery("");
                      setStatusFilter("all");
                    }}
                    className="btn btn-sm btn-secondary mt-4"
                  >
                    {t("dashboard.clearFilters")}
                  </button>
                </div>
              ) : viewMode === "ledger" ? (
                <AccountLedger
                  accounts={filteredAccounts}
                  sort={ledgerSort}
                  highlightedAccountId={focusAccountId}
                  onSortChange={setLedgerSort}
                  selectedIds={selectedAccountIds}
                  onSelectedIdsChange={setSelectedAccountIds}
                  hiddenSelectedCount={
                    [...selectedAccountIds].filter(
                      (id) => !filteredAccounts.some((a) => a.id === id)
                    ).length
                  }
                  onOpenDetail={(acc) => {
                    detailReturnFocusRef.current =
                      document.activeElement instanceof HTMLElement
                        ? document.activeElement
                        : null;
                    setDetailAccountId(acc.id);
                  }}
                />
              ) : nav === "all" && viewMode === "grouped" ? (
                <div className="space-y-6">
                  {groupedModules.map((group) => (
                    <section key={group.id}>
                      <div className="mb-2.5 flex flex-wrap items-center justify-between gap-2.5 px-0.5">
                        <div className="flex flex-wrap items-center gap-2">
                          <span
                            aria-hidden="true"
                            className={`h-3.5 w-[3px] shrink-0 rounded-full ${
                              group.isRunning
                                ? "bg-emerald-500"
                                : "bg-zinc-300 dark:bg-zinc-700"
                            }`}
                          />
                          <ToolBrandIcon toolId={group.id} size="sm" decorative />
                          <h2 className="text-body font-semibold tracking-tight text-zinc-900 dark:text-zinc-100">
                            {group.name}
                          </h2>
                          <span className="text-label-xs font-medium tabular-nums text-zinc-500 dark:text-zinc-400">
                            {tn("dashboard.accountCount", group.accounts.length)}
                          </span>
                          <span className="text-zinc-300 dark:text-zinc-700" aria-hidden="true">
                            ·
                          </span>
                          <span
                            className={`inline-flex items-center gap-1.5 text-label-xs font-medium ${
                              group.runningState === "running"
                                ? "text-emerald-700 dark:text-emerald-400"
                                : "text-zinc-500 dark:text-zinc-400"
                            }`}
                          >
                            {group.runningState === "running" && (
                              <span
                                className="h-1.5 w-1.5 rounded-full bg-emerald-500 shadow-[0_0_0_2px_rgba(16,185,129,0.2)]"
                                aria-hidden="true"
                              />
                            )}
                            {group.runningState === "running"
                              ? t("dashboard.clientRunning")
                              : group.runningState === "unknown"
                                ? t("dashboard.clientUnknown")
                                : t("dashboard.clientNotRunning")}
                          </span>
                          {group.activeAccount && (
                            <span className="hidden text-label-xs text-zinc-500 sm:inline dark:text-zinc-400">
                              {t("dashboard.currentMounted", {
                                label: group.activeAccount.label,
                              })}
                            </span>
                          )}
                        </div>

                        <span
                          aria-hidden="true"
                          className="hidden h-px flex-1 bg-zinc-200/70 sm:block dark:bg-white/[0.06]"
                        />

                        <div className="flex shrink-0 items-center gap-1">
                          <button
                            type="button"
                            onClick={() => void handleLaunchToolClient(group.id)}
                            disabled={launchingToolId === group.id}
                            title={
                              group.isRunning
                                ? t("dashboard.openClientAria", { name: group.name })
                                : t("dashboard.quickLaunchAria", { name: group.name })
                            }
                            aria-label={
                              group.isRunning
                                ? t("dashboard.openClientAria", { name: group.name })
                                : t("dashboard.quickLaunchAria", { name: group.name })
                            }
                            className="btn btn-xs btn-ghost shrink-0 gap-1 whitespace-nowrap"
                          >
                            {launchingToolId === group.id ? (
                              <Loader2
                                className="h-3 w-3 shrink-0 animate-spin"
                                aria-hidden="true"
                              />
                            ) : (
                              <Play className="h-3 w-3 shrink-0" aria-hidden="true" />
                            )}
                            {group.isRunning
                              ? t("dashboard.openClientBtn")
                              : t("dashboard.quickLaunchBtn")}
                          </button>

                          <button
                            type="button"
                            onClick={() => openImportModal(undefined, group.id)}
                            className="btn btn-xs btn-ghost shrink-0 gap-1 whitespace-nowrap"
                          >
                            <Plus className="h-3 w-3 shrink-0" aria-hidden="true" />
                            {t("dashboard.addAccountBtn")}
                          </button>
                        </div>
                      </div>

                      <div className="grid gap-3 [grid-template-columns:repeat(auto-fill,minmax(min(300px,100%),1fr))]">
                        {group.accounts.map((acc) => (
                          <AccountCard
                            key={acc.id}
                            account={acc}
                            highlighted={focusAccountId === acc.id}
                            onOpenBindModal={openBindModal}
                            onOpenDetail={handleOpenAccountDetail}
                          />
                        ))}

                        {group.accounts.length === 1 && !isFiltered && (
                          <SecondAccountGhostCard
                            toolName={group.name}
                            scopeHint={t("dashboard.addSecondAccountHint")}
                            onClick={() => openImportModal(undefined, group.id)}
                          />
                        )}
                      </div>
                    </section>
                  ))}
                </div>
              ) : (
                <div className="grid gap-3.5 [grid-template-columns:repeat(auto-fill,minmax(min(300px,100%),1fr))]">
                  {sortedFlatAccounts.map((acc) => (
                    <AccountCard
                      key={acc.id}
                      account={acc}
                      highlighted={focusAccountId === acc.id}
                      onOpenBindModal={openBindModal}
                      onOpenDetail={handleOpenAccountDetail}
                    />
                  ))}

                  {activeToolFilter &&
                    activeToolMeta &&
                    sortedFlatAccounts.length === 1 &&
                    !isFiltered && (
                      <SecondAccountGhostCard
                        toolName={activeToolMeta.name}
                        scopeHint={t("dashboard.addSecondAccountHint")}
                        onClick={() => openImportModal(undefined, activeToolFilter)}
                      />
                    )}
                </div>
              )}
              </div>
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
                <ApiAssetsView
                  selectedProviderId={selectedApiProviderId}
                  onSelectProvider={(id) => setNav(id ?? "api_assets")}
                  createTriggerSeq={apiCreateSeq}
                  onCreateTriggerConsumed={handleApiCreateConsumed}
                />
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
                <AgentBindingsView
                  active={viewKey === "agents"}
                  highlightAgentId={highlightAgentId}
                  onNavigate={setNav}
                  onOpenPluginSettings={() => {
                    setSettingsInitialTab("plugins");
                    setNav("settings");
                  }}
                />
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
                <RoutingTraceView
                  onOpenSimulation={(poolId) => {
                    setSimDefaultPoolId(poolId);
                    setSimDefaultModelId(undefined);
                    setSimModalOpen(true);
                  }}
                />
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
                <LogsPanel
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
                <SettingsView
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
                  onInitialTabConsumed={() => setSettingsInitialTab(undefined)}
                  onOpenOnboarding={handleOpenOnboarding}
                />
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
