import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowLeftRight,
  ArrowRight,
  CheckCircle2,
  Download,
  ExternalLink,
  Link2,
  Loader2,
  Moon,
  Power,
  Radio,
  RefreshCw,
  ShieldCheck,
  SlidersHorizontal,
  Sparkles,
  Sun,
  Unlink,
} from "lucide-react";
import { useFeedback, useQwitch } from "../context/QwitchContext";
import { isApiProviderToolId } from "../types/apiProvider";
import {
  usePoolActions,
  usePoolAgentActivity,
  usePoolBindings,
  usePoolGateway,
  usePoolGatewayBusy,
  usePoolPools,
  usePoolTraces,
} from "../context/usePoolPrototypeStore";
import { isDemoUpdateEnabled } from "../context/useAppUpdate";
import { useUpdateActions } from "../context/useUpdateActions";
import { getToolBrandMeta, getVisibleTools } from "../domain/toolRegistry";
import { getPluginById, usePluginCatalog } from "../domain/pluginCatalog";
import {
  getClaimReadiness,
  getEffectiveClaimStatus,
  selectScopedStats,
} from "../domain/selectors";
import { isSnapshotStale } from "../domain/time";
import { resolveRunningState } from "../domain/clientStatus";
import { computeAgentExposedModels } from "../domain/poolDomain";
import { BatchClaimBanner } from "../components/BatchClaimBanner";
import { ColdSwitchModal } from "../components/ColdSwitchModal";
import { AccountStatusBadge, ClaimStatusBadge } from "../components/StatusBadge";
import { toQuotaView } from "../components/ledger/ledgerModel";
import { QwitchLogo, ToolBrandIcon } from "../components/ToolBrandIcon";
import { AgentBrandIcon } from "../components/AgentBrandIcon";
import { SelectMenu } from "../components/ui/SelectMenu";
import { useSlidingIndicator } from "../components/ui/useSlidingIndicator";
import { useClientStatusPolling } from "./dashboard/useClientStatusPolling";
import { formatNumber, useI18n } from "../i18n";
import { localizeBackendError } from "../i18n/backendErrors";
import { localizedQuotaUnit } from "../domain/quotaText";
import { accountDisplayLabel } from "../domain/accountLabel";
import type { ToolId } from "../types/qwitch";
import type { AgentBinding, TrayNavigateTarget } from "../types/pool";

function formatCompactQuota(value: number): string {
  const rounded = Math.round(value * 100) / 100;
  return formatNumber(rounded, { maximumFractionDigits: 2 });
}

export function TrayPopover({
  onOpenMain,
}: {
  onOpenMain?: (target?: TrayNavigateTarget) => void;
}) {
  const { t, tn, resolvedLocale } = useI18n();
  const {
    adapters,
    accounts: allAccounts,
    isInitializing,
    clientStatuses,
    claimDailyBatch,
    requestColdSwitch,
    cancelColdSwitch,
    refreshAllQuotas,
    refreshClientStatuses,
    cstDayKey,
    theme,
    toggleTheme,
    quitApp,
    isTauriRuntime,
  } = useQwitch();
  const { switchDialog, batchProgress, updateInfo } = useFeedback();
  const pluginCatalog = usePluginCatalog();

  const accounts = useMemo(
    () => {
      // 目录快照变化时强制重算：getPluginById 读取的是模块级目录。
      void pluginCatalog;
      return allAccounts.filter((a) => {
        if (isApiProviderToolId(a.toolId)) return false;
        // 插件被移出用户集合后，其残留账号不应继续出现在托盘。
        // 目录里不存在的工具保持可见，避免启动期目录未就绪时整表消失。
        return getPluginById(a.toolId)?.added !== false;
      });
    },
    [allAccounts, pluginCatalog]
  );

  const [trayTab, setTrayTab] = useState<"accounts" | "pools">("accounts");
  const trayTabListRef = useRef<HTMLDivElement | null>(null);
  const trayTabIndicator = useSlidingIndicator(trayTabListRef, trayTab);
  const [confirmUnbindAgentId, setConfirmUnbindAgentId] = useState<string | null>(null);
  const [confirmQuit, setConfirmQuit] = useState(false);

  useEffect(() => {
    if (!confirmUnbindAgentId) return;
    const timer = window.setTimeout(() => setConfirmUnbindAgentId(null), 3000);
    return () => window.clearTimeout(timer);
  }, [confirmUnbindAgentId]);

  useEffect(() => {
    if (!confirmQuit) return;
    const timer = window.setTimeout(() => setConfirmQuit(false), 3000);
    return () => window.clearTimeout(timer);
  }, [confirmQuit]);

  useEffect(() => {
    if (!isTauriRuntime) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (switchDialog.account || document.querySelector('[role="dialog"], [role="alertdialog"]')) {
        return;
      }
      void import("@tauri-apps/api/window")
        .then(({ getCurrentWindow }) => getCurrentWindow().hide())
        .catch(() => {});
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [isTauriRuntime, switchDialog.account]);
  const [toolFilter, setToolFilter] = useState<"all" | ToolId>("all");
  const [batchRestarting, setBatchRestarting] = useState(false);
  const { gateway } = usePoolGateway();
  const { gatewayBusy } = usePoolGatewayBusy();
  const { pools } = usePoolPools();
  const { agentBindings: rawAgentBindings } = usePoolBindings();
  const { traces } = usePoolTraces();
  const { restartingAgentId, detectingAgents } = usePoolAgentActivity();
  const {
    toggleGateway,
    setAgentDefaultModel,
    unbindAgent,
    repairAgentDrift,
    restartAgentClient,
    detectAgentEnvironment,
    restartRunningDesktopAgents,
    refreshAgentRunning,
  } = usePoolActions();
  const agentBindings = useMemo(() => {
    void pluginCatalog;
    return rawAgentBindings.filter((binding) => {
      const plugin = getPluginById(binding.agentId);
      return !plugin || (plugin.added !== false && plugin.enabled !== false);
    });
  }, [rawAgentBindings, pluginCatalog]);
  const {
    installing: updateInstalling,
    runPrimaryAction: runUpdatePrimaryAction,
    primaryLabel: updatePrimaryLabel,
  } = useUpdateActions();

  const lastFocusProbeAtRef = useRef(0);
  const [repairingAll, setRepairingAll] = useState(false);

  // 托盘与主窗口是两个独立 webview：只在托盘可见时探测客户端/Agent 运行态，
  // 隐藏期间不轮询也不响应 focus，避免两个窗口重复 spawn 进程查询。
  const probeTrayStatuses = useCallback(
    (force = false) => {
      if (typeof document !== "undefined" && document.visibilityState !== "visible") return;
      const now = Date.now();
      if (!force && now - lastFocusProbeAtRef.current < 5_000) return;
      lastFocusProbeAtRef.current = now;
      void refreshClientStatuses();
      refreshAgentRunning();
    },
    [refreshAgentRunning, refreshClientStatuses]
  );

  useEffect(() => {
    probeTrayStatuses(true);
  }, [probeTrayStatuses]);

  useEffect(() => {
    const handleFocus = () => probeTrayStatuses();
    window.addEventListener("focus", handleFocus);
    return () => window.removeEventListener("focus", handleFocus);
  }, [probeTrayStatuses]);

  useClientStatusPolling(isTauriRuntime, probeTrayStatuses);

  useEffect(() => {
    const handleBlur = () => {
      if (switchDialog.account && switchDialog.phase === "confirm") {
        cancelColdSwitch();
      }
    };
    window.addEventListener("blur", handleBlur);
    return () => window.removeEventListener("blur", handleBlur);
  }, [cancelColdSwitch, switchDialog.account, switchDialog.phase]);

  const visibleTools = useMemo(() => {
    void pluginCatalog;
    return getVisibleTools(adapters, resolvedLocale).filter((tool) => tool.enabled);
  }, [adapters, resolvedLocale, pluginCatalog]);
  const isBusy = Boolean(batchProgress?.running);

  const globalStats = useMemo(() => {
    void cstDayKey;
    void pluginCatalog;
    return selectScopedStats(accounts, adapters, clientStatuses);
  }, [accounts, adapters, clientStatuses, cstDayKey, pluginCatalog]);

  const toolGroups = useMemo(() => {
    const knownToolIds = new Set<string>(visibleTools.map((t) => t.id));
    const extraIds = Array.from(
      new Set(accounts.map((a) => a.toolId).filter((id) => !knownToolIds.has(id)))
    );
    const ordered = [
      ...visibleTools.map((t) => ({ id: t.id, name: t.name })),
      ...extraIds.map((id) => ({ id, name: getToolBrandMeta(id, adapters).name })),
    ];

    return ordered.map((tool) => ({
      ...tool,
      accounts: accounts.filter((a) => a.toolId === tool.id),
      isRunning: Boolean(clientStatuses[tool.id]?.isRunning),
      runningState: resolveRunningState(clientStatuses[tool.id]),
    }));
  }, [accounts, visibleTools, adapters, clientStatuses]);

  const populatedGroups = useMemo(
    () => toolGroups.filter((g) => g.accounts.length > 0),
    [toolGroups]
  );

  const emptyToolNames = useMemo(
    () => toolGroups.filter((g) => g.accounts.length === 0).map((g) => g.name),
    [toolGroups]
  );

  const activeFilterValid =
    toolFilter === "all" || populatedGroups.some((g) => g.id === toolFilter);
  const resolvedToolFilter = activeFilterValid ? toolFilter : "all";

  const displayedGroups = useMemo(
    () =>
      resolvedToolFilter === "all"
        ? populatedGroups
        : populatedGroups.filter((g) => g.id === resolvedToolFilter),
    [populatedGroups, resolvedToolFilter]
  );

  const boundAgentCount = useMemo(
    () => agentBindings.filter((b) => b.mountedPoolIds.length > 0).length,
    [agentBindings]
  );
  const driftedAgents = useMemo(
    () => agentBindings.filter((b) => b.status === "drifted"),
    [agentBindings]
  );
  const runningDesktopAgents = useMemo(
    () =>
      agentBindings.filter((b) => b.requiresRestartOnGatewayChange === true && b.running),
    [agentBindings]
  );

  /**
   * Agent 接入列表的展示顺序。
   *
   * 托盘是「一瞥就要拿到」的场景：用户点开菜单栏图标时，最想看到的是
   * **此刻正在桌面上跑着的那个程序**——那是能立刻操作的对象。
   * 此前这里直接遍历后端返回顺序，运行中的 Agent 会被未接入的隔开
   * （实测顺序：运行中 → 运行中 → 未接入 → 运行中 → 未接入 → 未接入），
   * 用户得自己扫一遍才能找到正在用的那个。
   *
   * 分档优先级：
   *   0 运行中      —— 桌面端此刻活着，最高优先
   *   1 配置漂移    —— 已接入但配置与网关不一致，需要用户修复
   *   2 已接入未运行 —— 可一键启动
   *   3 未接入      —— 需要先去配置，优先级最低
   *
   * 同一档内的次级顺序：**已接入网关的排前面**。
   * 同为「桌面端正在跑」，已接入的那个在托盘里能直接切模型 / 重启 / 修复，
   * 未接入的只能看到「去接入」——后者属于配置动作，不是「此刻在用」。
   *
   * 注意：不要用 `lastHitAt` 做排序键。该字段是**展示型相对时间字符串**
   * （如「3 分钟前」「刚刚」，见 usePoolPrototypeStore 写入处），
   * 不是时间戳，`Date.parse` 恒为 NaN，据此排序会静默失效。
   */
  const sortedAgentBindings = useMemo(() => {
    const tier = (b: AgentBinding): number => {
      if (b.running) return 0;
      if (b.status === "drifted") return 1;
      if (b.mountedPoolIds.length > 0) return 2;
      return 3;
    };
    const mountedFirst = (b: AgentBinding): number =>
      b.mountedPoolIds.length > 0 ? 0 : 1;
    return [...agentBindings].sort(
      (a, b) => tier(a) - tier(b) || mountedFirst(a) - mountedFirst(b)
    );
  }, [agentBindings]);

  const headerSubtitle = useMemo(() => {
    if (trayTab === "pools") {
      const gw = gateway.running
        ? t("dashboard.gatewayRunning")
        : t("dashboard.gatewayStopped");
      const drift =
        driftedAgents.length > 0
          ? t("tray.subtitlePoolsDrift", { count: driftedAgents.length })
          : "";
      return t("tray.subtitlePools", {
        gw,
        bound: boundAgentCount,
        total: agentBindings.length,
        drift,
      });
    }
    if (accounts.length === 0) {
      return t("tray.subtitleEmpty");
    }
    if (globalStats.eligibleClaimTotal > 0) {
      return t("tray.subtitleAccountsClaim", {
        clients: globalStats.runningClientsCount,
        claimed: globalStats.claimedCount,
        total: globalStats.eligibleClaimTotal,
      });
    }
    return t("tray.subtitleAccountsCount", {
      clients: globalStats.runningClientsCount,
      count: accounts.length,
    });
  }, [
    trayTab,
    gateway.running,
    boundAgentCount,
    agentBindings.length,
    driftedAgents.length,
    accounts.length,
    globalStats,
    t,
  ]);

  const renderFooterClaimButton = () => {
    if (isBusy) {
      return (
        <button
          type="button"
          disabled
          className="btn btn-md btn-primary min-w-0 flex-1 shrink-0 gap-1.5 whitespace-nowrap disabled:opacity-75"
        >
          <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" aria-hidden="true" />
          {batchProgress?.action === "refresh"
            ? t("tray.batchRefreshing")
            : t("tray.batchClaiming")}
        </button>
      );
    }

    if (globalStats.claimActionState === "all_claimed") {
      const text =
        globalStats.unclaimedAuthMissingCount > 0
          ? t("tray.allClaimedAuthShort", {
              claimed: globalStats.claimedCount,
              total: globalStats.eligibleClaimTotal,
              missing: globalStats.unclaimedAuthMissingCount,
            })
          : t("tray.allClaimedShort", {
              claimed: globalStats.claimedCount,
              total: globalStats.eligibleClaimTotal,
            });
      return (
        <div
          role="status"
          title={text}
          className="badge badge-success min-w-0 flex-1 justify-center gap-1.5 px-3 py-2 text-xs font-medium"
        >
          <CheckCircle2 className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          <span className="truncate">{text}</span>
        </div>
      );
    }

    if (globalStats.claimActionState === "claimable") {
      return (
        <button
          type="button"
          onClick={() => void claimDailyBatch()}
          className="btn btn-md btn-primary min-w-0 flex-1 shrink-0 gap-1.5 whitespace-nowrap"
        >
          <Sparkles className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          {/* 用 batchClaimableCount：claimableCount 含手动领取型工具（豆包），
              它们不会进这个批量队列，标高了会让用户点了没反应 */}
          {t("tray.claimAllBtn", { count: globalStats.batchClaimableCount })}
        </button>
      );
    }

    if (globalStats.claimActionState === "verify_and_claim") {
      return (
        <button
          type="button"
          onClick={() => void claimDailyBatch(undefined, undefined, true)}
          className="btn btn-md btn-primary min-w-0 flex-1 shrink-0 gap-1.5 whitespace-nowrap"
        >
          <ShieldCheck className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          {globalStats.batchUnknownClaimCount > 0
            ? t("tray.verifyClaimBtn", { count: globalStats.unknownClaimCount })
            : t("tray.verifyStatusBtn", { count: globalStats.unknownClaimCount })}
        </button>
      );
    }

    // 只剩手动领取型工具（豆包）待领：一键领取覆盖不到它们，如实告知并引导回主面板，
    // 否则会落到下面的「无可领取」兜底，与卡片上明明可领的事实矛盾。
    if (globalStats.manualClaimCount > 0) {
      return (
        <button
          type="button"
          onClick={() => onOpenMain?.()}
          title={t("tray.goClaimManualTitle")}
          className="btn btn-md btn-secondary min-w-0 flex-1 shrink-0 gap-1.5 whitespace-nowrap"
        >
          <ExternalLink className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          {t("tray.manualClaimBtn", { count: globalStats.manualClaimCount })}
        </button>
      );
    }

    return (
      <div
        role="status"
        className="min-w-0 flex-1 truncate px-1 text-label-xs text-zinc-500 dark:text-zinc-400"
      >
        {globalStats.unclaimedAuthMissingCount > 0
          ? t("tray.authNeededBtn", { count: globalStats.unclaimedAuthMissingCount })
          : t("tray.noClaimableBtn")}
      </div>
    );
  };

  return (
    // tray-panel：托盘窗口是 transparent 的，阴影必须紧贴圆角且落在窗口
    // 留白内，否则会被窗口边界硬切成方形暗边；底色保持不透明以杜绝透出。
    // 详见 src/index.css 中 .tray-panel 的约束说明。
    <div className="tray-panel flex h-full w-full flex-col overflow-hidden text-zinc-900 dark:text-zinc-100">
      {/* 顶部栏 */}
      <header className="shrink-0 border-b border-zinc-200/70 bg-[var(--surface-card)] px-3.5 py-2.5 dark:border-white/[0.07] dark:bg-[var(--surface-sidebar)]">
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-2">
            <QwitchLogo size="sm" />
            <div className="min-w-0">
              <div className="text-xs leading-tight font-semibold tracking-tight text-zinc-900 dark:text-zinc-100">
                Qwitch
              </div>
              <div className="truncate text-label-xs leading-tight text-zinc-600 dark:text-zinc-400">
                {headerSubtitle}
              </div>
            </div>
          </div>

          <div className="flex shrink-0 items-center gap-1">
            {trayTab === "pools" ? (
              <button
                type="button"
                onClick={() => void detectAgentEnvironment()}
                disabled={detectingAgents}
                title={t("tray.redetectAria")}
                aria-label={t("tray.redetectAria")}
                className="group btn btn-icon btn-ghost disabled:opacity-45"
              >
                <RefreshCw
                  className={`h-3.5 w-3.5 transition-transform duration-200 ${
                    detectingAgents ? "animate-spin" : "group-hover:rotate-[24deg]"
                  }`}
                  aria-hidden="true"
                />
              </button>
            ) : (
              <button
                type="button"
                onClick={() => void refreshAllQuotas()}
                disabled={isBusy || accounts.length === 0}
                title={t("dashboard.refreshAll")}
                aria-label={t("dashboard.refreshAll")}
                className="group btn btn-icon btn-ghost disabled:opacity-45"
              >
                <RefreshCw
                  className={`h-3.5 w-3.5 transition-transform duration-200 ${
                    isBusy && batchProgress?.action === "refresh"
                      ? "animate-spin"
                      : "group-hover:rotate-[24deg]"
                  }`}
                  aria-hidden="true"
                />
              </button>
            )}

            <button
              type="button"
              onClick={toggleTheme}
              title={t("common.toggleTheme")}
              aria-label={t("common.toggleThemeAria")}
              className="btn btn-icon btn-ghost"
            >
              {theme === "dark" ? (
                <Sun className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <Moon className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </button>

            <button
              type="button"
              onClick={() => onOpenMain?.()}
              className="btn btn-xs btn-secondary ml-0.5 shrink-0 gap-1 whitespace-nowrap"
            >
              {t("tray.mainPanel")}
              <ExternalLink className="h-3 w-3 shrink-0" aria-hidden="true" />
            </button>
          </div>
        </div>

        {/* 托盘双态切换：账号与签到 | Agent 接入 */}
        <div
          ref={trayTabListRef}
          role="tablist"
          aria-label={t("tray.mainPanel")}
          className="relative mt-2 grid grid-cols-2 gap-1 rounded-xl bg-zinc-100 p-0.5 dark:bg-zinc-800/80"
        >
          {trayTabIndicator.ready && (
            <span
              aria-hidden="true"
              className="slide-indicator rounded-[10px] bg-white shadow-2xs dark:bg-zinc-700"
              style={
                {
                  top: 2,
                  bottom: 2,
                  "--slide-w": `${trayTabIndicator.width}px`,
                  "--slide-x": `${trayTabIndicator.left}px`,
                } as React.CSSProperties
              }
            />
          )}
          <button
            type="button"
            role="tab"
            data-tab-key="accounts"
            aria-selected={trayTab === "accounts"}
            onClick={() => setTrayTab("accounts")}
            className={`relative z-[1] rounded-lg px-2 py-1 text-label-xs font-medium transition-colors ${
              trayTab === "accounts"
                ? "text-zinc-900 dark:text-zinc-100"
                : "text-zinc-600 hover:text-zinc-900 dark:text-zinc-400 dark:hover:text-zinc-100"
            }`}
          >
            {t("tray.tabAccounts")}
          </button>
          <button
            type="button"
            role="tab"
            data-tab-key="pools"
            aria-selected={trayTab === "pools"}
            onClick={() => setTrayTab("pools")}
            className={`relative z-[1] inline-flex items-center justify-center gap-1.5 rounded-lg px-2 py-1 text-label-xs font-medium transition-colors ${
              trayTab === "pools"
                ? "text-zinc-900 dark:text-zinc-100"
                : "text-zinc-600 hover:text-zinc-900 dark:text-zinc-400 dark:hover:text-zinc-100"
            }`}
          >
            <span
              className={`h-1.5 w-1.5 rounded-full ${
                driftedAgents.length > 0
                  ? "bg-amber-500"
                  : gateway.running
                    ? "bg-emerald-500"
                    : "bg-zinc-400"
              }`}
            />
            <span>{t("tray.tabAgents")}</span>
            <span className="tabular-nums opacity-75">
              {boundAgentCount}/{agentBindings.length}
            </span>
          </button>
        </div>

        {/* 快捷工具筛选条
            语义上这是「筛选器」而不是「标签页」：它过滤下方列表，不会切换出
            另一个面板。此前误用 role="tablist" + role="tab"，读屏会把它当成
            标签页念（而内容区并没有对应的 tabpanel），语义是错的。
            改用 group + aria-pressed：一个筛选组，组内按钮是独立开关。 */}
        {trayTab === "accounts" && populatedGroups.length > 1 && (
          <div
            role="group"
            aria-label={t("tray.toolFilterAria")}
            onWheel={(e) => {
              const el = e.currentTarget;
              if (el.scrollWidth <= el.clientWidth) return;
              if (Math.abs(e.deltaY) > Math.abs(e.deltaX)) {
                el.scrollLeft += e.deltaY;
              }
            }}
            className="mask-fade-r scrollbar-none mt-2 flex items-center gap-1 overflow-x-auto scroll-smooth pr-6 pb-0.5"
          >
            <button
              type="button"
              aria-pressed={resolvedToolFilter === "all"}
              onClick={() => setToolFilter("all")}
              className={`chip ${resolvedToolFilter === "all" ? "chip-active" : ""}`}
            >
              {t("common.all")}
              <span className="tabular-nums opacity-80">{accounts.length}</span>
            </button>
            {populatedGroups.map((g) => {
              const selected = resolvedToolFilter === g.id;
              return (
                <button
                  key={g.id}
                  type="button"
                  aria-pressed={selected}
                  onClick={() => setToolFilter(g.id)}
                  className={`chip ${selected ? "chip-active" : ""}`}
                >
                  <ToolBrandIcon toolId={g.id} size="xs" decorative />
                  <span>{g.name}</span>
                  <span className="tabular-nums opacity-80">{g.accounts.length}</span>
                </button>
              );
            })}
          </div>
        )}
      </header>

      {/* 更新提示条带：置于顶栏之下，不挤压品牌顶栏与圆角 */}
      {(isTauriRuntime || isDemoUpdateEnabled()) && updateInfo?.updateAvailable && (
        <div className="qwt-rail-active flex shrink-0 items-center gap-2 border-b border-zinc-200/70 bg-[var(--surface-card)] px-3.5 py-2 dark:border-white/[0.07] dark:bg-[var(--surface-elevated)]">
          <Sparkles
            className="h-3.5 w-3.5 shrink-0 text-brand-600 dark:text-brand-400"
            aria-hidden="true"
          />
          <span className="flex min-w-0 flex-1 items-center gap-1.5 text-label-xs leading-snug text-zinc-700 dark:text-zinc-200">
            <span className="truncate">{t("update.found")}</span>
            <span className="badge badge-brand font-mono font-semibold">
              v{updateInfo.latestVersion}
            </span>
          </span>

          <button
            type="button"
            disabled={updateInstalling}
            onClick={() => void runUpdatePrimaryAction()}
            title={updatePrimaryLabel}
            aria-label={updatePrimaryLabel}
            className="btn btn-icon btn-brand-soft h-6 w-6 min-h-0 min-w-0 shrink-0 disabled:opacity-60"
          >
            {updateInstalling ? (
              <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
            ) : (
              <Download className="h-3 w-3" aria-hidden="true" />
            )}
          </button>

          {onOpenMain && (
            <button
              type="button"
              onClick={() => onOpenMain({ nav: "settings", settingsTab: "about" })}
              title={t("tray.updateDetailsAria")}
              aria-label={t("tray.updateDetailsAria")}
              className="btn btn-icon btn-ghost h-6 w-6 min-h-0 min-w-0 shrink-0"
            >
              <ExternalLink className="h-3 w-3" aria-hidden="true" />
            </button>
          )}
        </div>
      )}

      {/* 账号 / Agent 接入滚动画布
          mask-fade-b-lg：渐隐高度对齐底部操作栏，让最后一张卡片自然隐入，
          而非被底栏硬切一半。

          role="tabpanel"：上方是真正的 tablist（账号与签到 | Agent 接入），
          此处是它唯一的内容区域。补上 tabpanel 角色后，tab ↔ panel 的
          关联才完整，读屏在切换后会正确播报新面板的名称。 */}
      <div
        role="tabpanel"
        aria-label={trayTab === "pools" ? t("tray.tabAgents") : t("tray.tabAccounts")}
        className="mask-fade-b-lg min-h-0 flex-1 overflow-y-auto scroll-smooth p-3 pb-8"
      >
        {trayTab === "pools" ? (
          <div key="pools" className="qwt-fade-in space-y-2.5">
            {/* 本地网关控制条：微点阵仪器状态带 */}
            <div className="qwt-dot-grid flex items-center justify-between gap-2 rounded-card border border-zinc-200/70 bg-[var(--surface-card)] px-3 py-2 dark:border-white/[0.07]">
              <div
                className="flex min-w-0 items-center gap-2 text-xs"
                title={t("tray.gatewayAddress", {
                  host: gateway.host,
                  port: gateway.port,
                })}
              >
                <span
                  className={`h-2 w-2 shrink-0 rounded-full ${
                    gateway.running ? "qwt-pulse-dot dot-success" : "dot-muted"
                  }`}
                />
                <span className="truncate font-semibold text-zinc-900 dark:text-zinc-100">
                  {gateway.running ? t("tray.gatewayRunning") : t("tray.gatewayStopped")}
                </span>
                <span className="shrink-0 font-mono text-[10px] tabular-nums text-zinc-500 dark:text-zinc-400">
                  :{gateway.port}
                </span>
              </div>
              <div className="flex shrink-0 items-center gap-1.5">
                <button
                  type="button"
                  onClick={() => void toggleGateway()}
                  disabled={gatewayBusy}
                  aria-busy={gatewayBusy}
                  className={`btn btn-xs shrink-0 gap-1 disabled:cursor-not-allowed disabled:opacity-60 ${
                    gateway.running ? "btn-secondary" : "btn-primary"
                  }`}
                >
                  {gatewayBusy ? (
                    <Loader2 className="h-3 w-3 shrink-0 animate-spin" aria-hidden="true" />
                  ) : null}
                  {gatewayBusy
                    ? t("common.processing")
                    : gateway.running
                      ? t("tray.stop")
                      : t("tray.start")}
                </button>
              </div>
            </div>

            {/* 场景化快捷动作条：配置漂移优先一键修复，其次运行中桌面端批量重启 */}
            {driftedAgents.length > 0 ? (
              <div className="flex items-center justify-between gap-2 rounded-xl border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-xs text-amber-900 dark:text-amber-200">
                <span className="flex min-w-0 items-center gap-1.5 font-medium">
                  <AlertTriangle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  <span className="truncate">
                    {t("tray.driftAlert", { count: driftedAgents.length })}
                  </span>
                </span>
                <button
                  type="button"
                  disabled={repairingAll}
                  onClick={() => {
                    if (repairingAll) return;
                    setRepairingAll(true);
                    void (async () => {
                      try {
                        // 逐个 await + 单点容错：守卫必须等后端真正返回才解锁，
                        // 且单个 Agent 修复失败不得中断其余 Agent。
                        for (const d of driftedAgents) {
                          try {
                            await repairAgentDrift(d.agentId);
                          } catch (err) {
                            console.warn("[Qwitch] 修复 Agent 漂移失败:", d.agentId, err);
                          }
                        }
                      } finally {
                        setRepairingAll(false);
                      }
                    })();
                  }}
                  className="btn btn-xs btn-primary shrink-0"
                >
                  {t("tray.repairAll")}
                </button>
              </div>
            ) : runningDesktopAgents.length > 0 ? (
              <div className="surface-card flex items-center justify-between gap-2 px-3 py-1.5 text-label-xs">
                <span className="truncate text-zinc-600 dark:text-zinc-300">
                  {t("tray.runningAgents", { count: runningDesktopAgents.length })}
                </span>
                <button
                  type="button"
                  disabled={batchRestarting}
                  aria-busy={batchRestarting}
                  onClick={async () => {
                    setBatchRestarting(true);
                    try {
                      await restartRunningDesktopAgents();
                    } finally {
                      setBatchRestarting(false);
                    }
                  }}
                  className="btn btn-xs btn-secondary shrink-0 gap-1 disabled:cursor-not-allowed disabled:opacity-60"
                >
                  {batchRestarting ? (
                    <Loader2 className="h-2.5 w-2.5 animate-spin" aria-hidden="true" />
                  ) : null}
                  {batchRestarting ? t("tray.batchRestarting") : t("tray.batchRestart")}
                </button>
              </div>
            ) : null}

            {/* 各目标 Agent 快捷面板（按单 Agent 独立目录隔离，支持热切默认模型、重启、修复、解绑与直达配置） */}
            <section className="space-y-1.5" aria-label={t("tray.sectionAgents")}>
              <div className="flex items-center justify-between px-1 text-label-xs font-semibold text-zinc-500 dark:text-zinc-400">
                <span>{t("tray.sectionAgents")}</span>
                <span>{t("tray.sectionAgentsHint")}</span>
              </div>
              {sortedAgentBindings.map((b) => {
                const isMounted = b.mountedPoolIds.length > 0;
                const exposed = isMounted ? computeAgentExposedModels(b, pools) : [];
                const selectedVal = exposed.some((m) => m.key === b.defaultModelKey)
                  ? (b.defaultModelKey ?? "")
                  : "";

                if (!isMounted) {
                  return (
                    <div
                      key={b.agentId}
                      className="flex items-center justify-between gap-2 rounded-card border border-zinc-200/60 bg-white/60 px-2.5 py-1.5 dark:border-white/[0.06] dark:bg-white/[0.02]"
                    >
                      <div className="flex min-w-0 items-center gap-1.5">
                        <AgentBrandIcon agentId={b.agentId} size="xs" />
                        <span className="truncate text-xs font-medium text-zinc-700 dark:text-zinc-200">
                          {b.name}
                        </span>
                        <span
                          className={`badge shrink-0 ${
                            !b.installed && b.agentId !== "opencode"
                              ? "badge-neutral"
                              : b.running
                                ? "badge-success"
                                : "badge-neutral"
                          }`}
                        >
                          {!b.installed && b.agentId !== "opencode"
                            ? t("tray.notInstalled")
                            : b.running
                              ? t("tray.running")
                              : t("tray.unbound")}
                        </span>
                      </div>
                      <button
                        type="button"
                        onClick={() => onOpenMain?.({ nav: "agents", agentId: b.agentId })}
                        className="btn btn-xs btn-ghost shrink-0 text-zinc-600 hover:text-zinc-900 dark:text-zinc-300 dark:hover:text-zinc-100"
                      >
                        {t("tray.bind")}
                      </button>
                    </div>
                  );
                }

                const boundPlan = pools.find((p) => p.id === b.mountedPoolIds[0]);

                return (
                  <div key={b.agentId} className="surface-card space-y-2 p-2.5">
                    <div className="flex items-start justify-between gap-2">
                      <div className="min-w-0 flex-1">
                        <div className="flex min-w-0 items-center gap-1.5">
                          <AgentBrandIcon agentId={b.agentId} size="xs" />
                          <span className="truncate text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                            {b.name}
                          </span>
                          {b.running && (
                            <span
                              title={t("tray.running")}
                              className="h-1.5 w-1.5 shrink-0 rounded-full dot-success"
                            />
                          )}
                          {b.status === "drifted" && (
                            <span className="badge badge-warn shrink-0">
                              <AlertTriangle className="h-2.5 w-2.5" aria-hidden="true" />
                              {t("tray.drifted")}
                            </span>
                          )}
                          {b.status === "needs_restart" && (
                            <span className="badge badge-info shrink-0">
                              {t("tray.needsRestart")}
                            </span>
                          )}
                        </div>
                        {boundPlan && (
                          <div
                            title={`${localizeBackendError(boundPlan.name)} · ${tn("tray.modelCount", exposed.length)}`}
                            className="mt-0.5 flex items-center gap-1.5 pl-5 text-label-xs text-zinc-500 dark:text-zinc-400"
                          >
                            <span className="truncate">{localizeBackendError(boundPlan.name)}</span>
                            <span className="shrink-0 font-mono text-[10px] tabular-nums opacity-80">
                              · {exposed.length}m
                            </span>
                          </div>
                        )}
                      </div>

                      {b.status === "drifted" ? (
                        <button
                          type="button"
                          onClick={() => repairAgentDrift(b.agentId)}
                          className="btn btn-xs btn-brand-soft shrink-0"
                        >
                          {t("tray.repair")}
                        </button>
                      ) : b.agentId !== "opencode" && b.installed ? (
                        <button
                          type="button"
                          onClick={() => void restartAgentClient(b.agentId)}
                          disabled={restartingAgentId === b.agentId}
                          aria-busy={restartingAgentId === b.agentId}
                          className={`btn btn-xs shrink-0 gap-1 disabled:cursor-not-allowed disabled:opacity-60 ${
                            b.status === "needs_restart" ? "btn-sky-soft" : "btn-secondary"
                          }`}
                        >
                          {restartingAgentId === b.agentId ? (
                            <Loader2 className="h-2.5 w-2.5 shrink-0 animate-spin" aria-hidden="true" />
                          ) : null}
                          {restartingAgentId === b.agentId
                            ? t("common.processing")
                            : b.running
                              ? t("tray.restart")
                              : t("tray.launch")}
                        </button>
                      ) : null}
                    </div>

                    <div className="flex items-center gap-1">
                      <SelectMenu
                        value={selectedVal}
                        disabled={exposed.length === 0}
                        ariaLabel={t("tray.switchModelAria", { name: b.name })}
                        minMenuWidth={220}
                        className="min-w-0 flex-1 bg-zinc-50 text-label-xs dark:bg-zinc-800"
                        height="h-7"
                        options={
                          exposed.length === 0
                            ? [{ value: "", label: t("tray.noModelOption"), disabled: true }]
                            : exposed.map((m) => ({
                                value: m.key,
                                label: `★ ${m.collision ? m.displayName : `${m.displayName} · ${localizeBackendError(m.poolName)}`}`,
                              }))
                        }
                        onChange={(val) => {
                          if (val) {
                            setAgentDefaultModel(b.agentId, val);
                          }
                        }}
                      />

                      <button
                        type="button"
                        onClick={() => onOpenMain?.({ nav: "agents", agentId: b.agentId })}
                        aria-label={t("tray.configureAgentAria", { name: b.name })}
                        className="btn btn-icon btn-ghost shrink-0"
                      >
                        <SlidersHorizontal className="h-3 w-3" aria-hidden="true" />
                      </button>

                      {confirmUnbindAgentId === b.agentId ? (
                        <button
                          type="button"
                          onClick={() => {
                            setConfirmUnbindAgentId(null);
                            unbindAgent(b.agentId);
                          }}
                          aria-label={`${t("tray.confirmUnbind")} ${b.name}`}
                          className="btn btn-xs btn-danger shrink-0"
                        >
                          {t("tray.confirmUnbind")}
                        </button>
                      ) : (
                        <button
                          type="button"
                          onClick={() => setConfirmUnbindAgentId(b.agentId)}
                          aria-label={t("tray.unbindAgentAria", { name: b.name })}
                          className="btn btn-icon btn-ghost shrink-0 hover:text-rose-600 dark:hover:text-rose-400"
                        >
                          <Unlink className="h-3 w-3" aria-hidden="true" />
                        </button>
                      )}
                    </div>
                  </div>
                );
              })}
            </section>

            {/* 路由观测快捷跳转 */}
            {traces.length > 0 && (
              <div className="surface-card flex items-center justify-between gap-2 px-3 py-2 text-label-xs">
                <span className="flex min-w-0 items-center gap-1.5 text-zinc-600 dark:text-zinc-300">
                  <Radio className="h-3.5 w-3.5 shrink-0 text-brand-600 dark:text-brand-400" aria-hidden="true" />
                  <span className="truncate">{t("tray.recentTraces", { count: traces.length })}</span>
                </span>
                <button
                  type="button"
                  onClick={() => onOpenMain?.({ nav: "routing" })}
                  className="inline-flex shrink-0 items-center gap-1 font-medium text-brand-700 hover:underline dark:text-brand-300"
                >
                  {t("tray.viewTrace")}
                  <ArrowRight className="h-3 w-3" aria-hidden="true" />
                </button>
              </div>
            )}
          </div>
        ) : (
          <div key="accounts" className="qwt-fade-in space-y-2.5">
            <BatchClaimBanner compact />

        {isInitializing ? (
          <div className="space-y-2.5" aria-label={t("common.loading")} role="status">
            {[0, 1, 2].map((i) => (
              <div
                key={i}
                className="h-16 animate-pulse rounded-2xl border border-zinc-200 bg-zinc-100 dark:border-zinc-800 dark:bg-zinc-800/60"
              />
            ))}
          </div>
        ) : accounts.length === 0 ? (
          <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-zinc-200 bg-white px-4 py-10 text-center dark:border-zinc-800 dark:bg-zinc-900">
            <QwitchLogo size="md" />
            <div className="mt-3 text-xs font-semibold text-zinc-900 dark:text-zinc-100">
              {t("tray.emptyTitle")}
            </div>
            <p className="mt-1 text-label-xs leading-relaxed text-zinc-600 dark:text-zinc-400">
              {t("tray.emptyDesc")}
            </p>
            <button
              type="button"
              onClick={() => onOpenMain?.()}
              className="btn btn-md btn-primary mt-3.5 gap-1.5"
            >
              {t("tray.openMainImport")}
              <ExternalLink className="h-3 w-3" aria-hidden="true" />
            </button>
          </div>
        ) : (
          <>
            {displayedGroups.map((group) => {
              const adapter = adapters.find((a) => a.id === group.id);
              const supportsClaim = adapter ? adapter.capabilities.supportsDailyClaim : false;
              const supportsSwitch = adapter
                ? adapter.capabilities.supportsClientSwitch
                : group.id !== "codearts";

              return (
                <section key={group.id} className="space-y-1.5">
                  <div className="flex items-center justify-between px-1">
                    <div className="flex min-w-0 items-center gap-1.5">
                      <ToolBrandIcon toolId={group.id} size="xs" decorative />
                      <span className="truncate text-label-xs font-semibold text-zinc-800 dark:text-zinc-200">
                        {group.name}
                      </span>
                      <span className="badge badge-neutral tabular-nums">
                        {group.accounts.length}
                      </span>
                    </div>
                    <span
                      title={
                        group.runningState === "unknown"
                          ? t("clientStatus.probeFailedHint")
                          : undefined
                      }
                      className={`inline-flex shrink-0 items-center gap-1 rounded-full px-1.5 py-0.5 text-label-xs font-medium ${
                        group.runningState === "running"
                          ? "tone-success"
                          : "text-zinc-600 dark:text-zinc-400"
                      }`}
                    >
                      {group.runningState === "running" && (
                        <span className="dot-success h-1.5 w-1.5 rounded-full" />
                      )}
                      {group.runningState === "running"
                        ? t("tray.running")
                        : group.runningState === "unknown"
                          ? t("tray.unknown")
                          : t("tray.notRunning")}
                    </span>
                  </div>

                  <div className="space-y-1.5">
                    {group.accounts.map((acc) => {
                      const effectiveClaim = getEffectiveClaimStatus(acc);
                      const missingApiToken = acc.hasApiToken === false;
                      const missingLocal = supportsSwitch && acc.hasLocalSnapshot === false;
                      const isDisabled = acc.status === "disabled";
                      const firstBucket = acc.latestQuota?.buckets[0];
                      // 额度判定统一走 ledgerModel：托盘曾把「Qoder 签到桶 / 无总量桶 / 百分比桶」
                      // 的规则在这里重写了一遍，与主窗台账各改各的迟早分叉。
                      const quotaView = toQuotaView(acc);
                      const isQoderClaimBucket = quotaView.kind === "claim";
                      const isQoderClaimed =
                        isQoderClaimBucket && effectiveClaim === "claimed";
                      const isQoderPendingVerify =
                        isQoderClaimBucket &&
                        !isQoderClaimed &&
                        effectiveClaim !== "available";
                      const pct = isQoderClaimed ? 100 : isQoderPendingVerify ? 0 : quotaView.pct;

                      // 领取就绪口径统一走 selectors：手动领取型工具在这里天然
                      // batchEligible=false，不会再出现「点了只弹一句 toast」的死路。
                      const readiness = getClaimReadiness(acc, adapters);
                      const canInlineClaim =
                        readiness.batchEligible && readiness.state === "claimable";

                      // 手动领取型工具且今日待领：托盘只做「快速判断」，引导回主面板卡片
                      const manualClaimPending = readiness.state === "manual";

                      // 托盘是「快速判断」入口：额度数字必须自带新鲜度信号，
                      // 否则用户会把昨天的水位当成今天的水位。
                      const quotaStale = isSnapshotStale(acc.latestQuota?.fetchedAt);

                      return (
                        <div
                          key={acc.id}
                          className={`surface-card surface-interactive px-3 py-2.5 ${
                            acc.isActiveOnClient
                              ? "qwt-rail-active bg-brand-500/[0.03] dark:bg-brand-400/[0.05]"
                              : isDisabled
                                ? "opacity-75"
                                : ""
                          }`}
                        >
                          {/* 主行：账号标识 + 状态徽标 + 单行快捷操作 */}
                          <div className="flex items-center justify-between gap-2">
                            <div className="flex min-w-0 items-center gap-1.5">
                              <span
                                title={`${accountDisplayLabel(acc, t, adapters)} · ${acc.uidMasked}`}
                                className="truncate text-xs font-semibold text-zinc-900 dark:text-zinc-100"
                              >
                                {accountDisplayLabel(acc, t, adapters)}
                              </span>
                              {acc.latestQuota?.planName && (
                                <span className="shrink-0 text-label-xs text-zinc-500 dark:text-zinc-400">
                                  · {localizeBackendError(acc.latestQuota.planName)}
                                </span>
                              )}
                            </div>

                            <div className="flex shrink-0 items-center gap-1.5">
                              {acc.status !== "active" || missingApiToken || missingLocal ? (
                                <AccountStatusBadge
                                  status={acc.status}
                                  missingApiToken={missingApiToken}
                                  missingLocalSnapshot={missingLocal}
                                />
                              ) : (
                                supportsClaim && <ClaimStatusBadge status={effectiveClaim} />
                              )}

                              {canInlineClaim && (
                                <button
                                  type="button"
                                  disabled={isBusy}
                                  onClick={() => void claimDailyBatch([acc.id])}
                                  className="btn btn-xs btn-sky-soft shrink-0 gap-1 whitespace-nowrap disabled:cursor-not-allowed disabled:opacity-45"
                                >
                                  <Sparkles className="h-2.5 w-2.5 shrink-0" aria-hidden="true" />
                                  {t("card.claim")}
                                </button>
                              )}

                              {manualClaimPending && onOpenMain && (
                                <button
                                  type="button"
                                  title={t("tray.goClaimManualTitle")}
                                  onClick={() => onOpenMain({ nav: acc.toolId })}
                                  className="btn btn-xs btn-sky-soft shrink-0 gap-1 whitespace-nowrap"
                                >
                                  {t("tray.goClaimManual")}
                                  <ExternalLink className="h-2.5 w-2.5 shrink-0" aria-hidden="true" />
                                </button>
                              )}

                              {missingLocal ? (
                                <span className="badge badge-neutral shrink-0 whitespace-nowrap">
                                  {t("tray.unlinkedLocal")}
                                </span>
                              ) : acc.isActiveOnClient ? (
                                <span className="inline-flex shrink-0 items-center gap-1 whitespace-nowrap text-label-xs font-medium text-brand-700 dark:text-brand-300">
                                  <span className="qwt-node qwt-check-pop h-3 w-3 shrink-0" aria-hidden="true" />
                                  {t("tray.inUse")}
                                </span>
                              ) : (
                                <button
                                  type="button"
                                  disabled={
                                    isDisabled ||
                                    isBusy ||
                                    adapters.find((a) => a.id === acc.toolId)?.capabilities
                                      .supportsClientSwitch !== true
                                  }
                                  title={t("card.switchToClient")}
                                  onClick={() => requestColdSwitch(acc)}
                                  className="btn btn-xs btn-brand-soft shrink-0 gap-1 whitespace-nowrap disabled:cursor-not-allowed disabled:opacity-45"
                                >
                                  <ArrowLeftRight className="h-2.5 w-2.5 shrink-0" aria-hidden="true" />
                                  {t("tray.switch")}
                                </button>
                              )}
                            </div>
                          </div>

                          {/* 额度水位条 */}
                          {!missingApiToken && firstBucket ? (
                            <div className="mt-2">
                              <div className="flex items-center justify-between gap-2 text-label-xs">
                                <span className="flex min-w-0 items-center gap-1">
                                  <span className="truncate text-zinc-500 dark:text-zinc-400">
                                    {localizeBackendError(firstBucket.label)}
                                  </span>
                                  {quotaStale && (
                                    <span
                                      className="badge badge-warn"
                                      title={t("card.staleTitle")}
                                    >
                                      {t("tray.stale")}
                                    </span>
                                  )}
                                </span>
                                <span className="flex shrink-0 items-center gap-1.5 font-medium tabular-nums text-zinc-700 dark:text-zinc-300">
                                  <span>
                                    {isQoderClaimBucket || firstBucket.hasTotal === false ? (
                                      <>
                                        {formatCompactQuota(firstBucket.remaining)}{" "}
                                        {localizedQuotaUnit(firstBucket.unit, t)}
                                      </>
                                    ) : firstBucket.unit === "%" ? (
                                      <>{formatCompactQuota(firstBucket.remaining)}%</>
                                    ) : (
                                      <>
                                        {formatCompactQuota(firstBucket.remaining)} /{" "}
                                        {formatCompactQuota(firstBucket.total)}{" "}
                                        {localizedQuotaUnit(firstBucket.unit, t)}
                                      </>
                                    )}
                                  </span>
                                  {pct !== null && !isQoderClaimed && !isQoderClaimBucket && (
                                    <span className="text-zinc-900 dark:text-zinc-100">
                                      {t("card.remainingPct", { pct })}
                                    </span>
                                  )}
                                </span>
                              </div>
                              {pct !== null && (
                                <div
                                  role="progressbar"
                                  aria-label={`${accountDisplayLabel(acc, t, adapters)} ${localizeBackendError(firstBucket.label)}`}
                                  aria-valuenow={pct}
                                  aria-valuemin={0}
                                  aria-valuemax={100}
                                  className="meter meter-sm mt-1"
                                >
                                  <div
                                    className="meter-fill"
                                    data-tone={
                                      isQoderClaimed
                                        ? "success"
                                        : pct <= 15
                                          ? "critical"
                                          : pct <= 35
                                            ? "low"
                                            : undefined
                                    }
                                    style={{ transform: `scaleX(${Math.max(0, Math.min(100, pct)) / 100})` }}
                                  />
                                </div>
                              )}
                            </div>
                          ) : missingApiToken ? (
                            <div className="mt-1.5 flex items-center justify-between gap-2 text-label-xs text-amber-800 dark:text-amber-300">
                              <span className="truncate">{t("tray.missingTokenHint")}</span>
                              {onOpenMain && (
                                <button
                                  type="button"
                                  onClick={() => onOpenMain({ nav: acc.toolId })}
                                  className="inline-flex shrink-0 items-center gap-0.5 font-medium underline underline-offset-2 transition hover:text-amber-950 dark:hover:text-amber-200"
                                >
                                  {t("tray.goAuth")}
                                  <ExternalLink className="h-2.5 w-2.5" aria-hidden="true" />
                                </button>
                              )}
                            </div>
                          ) : null}
                        </div>
                      );
                    })}
                  </div>
                </section>
              );
            })}

            {emptyToolNames.length > 0 && resolvedToolFilter === "all" && (
              <button
                type="button"
                onClick={() => onOpenMain?.()}
                className="flex w-full items-center justify-between gap-2 rounded-xl border border-dashed border-zinc-900/[0.1] bg-white/80 px-3 py-2 text-left text-label-xs text-zinc-600 transition hover:border-zinc-900/[0.18] hover:bg-white hover:text-zinc-900 dark:border-white/[0.1] dark:bg-white/[0.03] dark:text-zinc-400 dark:hover:border-white/[0.18] dark:hover:bg-white/[0.06] dark:hover:text-zinc-200"
              >
                <span className="truncate">
                  {t("tray.unimportedTools", { names: emptyToolNames.join(" · ") })}
                </span>
                <span className="shrink-0 font-medium text-zinc-800 dark:text-zinc-200">
                  {t("tray.goMainAdd")}
                </span>
              </button>
            )}
          </>
        )}
          </div>
        )}
      </div>

      {/* 底部智能操作栏
          底色保持完全不透明、不使用 backdrop-filter：托盘窗口是 transparent 的，
          半透明 + backdrop 会渲染出不可控的色块（详见 index.css 的 .tray-panel 注释）。 */}
      <footer className="flex shrink-0 items-center gap-2 border-t border-zinc-200/70 bg-[var(--surface-card)] px-3.5 py-2.5 dark:border-white/[0.07] dark:bg-[var(--surface-sidebar)]">
        {trayTab === "pools" ? (
          <button
            type="button"
            onClick={() => onOpenMain?.({ nav: "agents" })}
            className="btn btn-md btn-secondary min-w-0 flex-1 gap-1.5 whitespace-nowrap"
          >
            <Link2 className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            {t("tray.openAgentsWorkspace")}
          </button>
        ) : (
          renderFooterClaimButton()
        )}

        {(gateway.running || isBusy) && confirmQuit ? (
          <button
            type="button"
            onClick={() => {
              setConfirmQuit(false);
              void quitApp();
            }}
            aria-label={t("tray.confirmQuitAria")}
            className="btn btn-md btn-danger shrink-0 gap-1 whitespace-nowrap"
          >
            <Power className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            {t("tray.confirmQuit")}
          </button>
        ) : (
          <button
            type="button"
            onClick={() => {
              if (gateway.running || isBusy) {
                setConfirmQuit(true);
              } else {
                void quitApp();
              }
            }}
            aria-label={t("tray.quitAria")}
            className="btn btn-md btn-ghost shrink-0 gap-1 whitespace-nowrap text-zinc-500 hover:text-zinc-900 dark:text-zinc-400 dark:hover:text-zinc-100"
          >
            <Power className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            {t("tray.quit")}
          </button>
        )}
      </footer>

      <ColdSwitchModal />
    </div>
  );
}
