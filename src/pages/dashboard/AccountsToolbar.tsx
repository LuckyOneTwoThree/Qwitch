import type { RefObject } from "react";
import {
  Activity,
  ArrowUpDown,
  CheckCircle2,
  Layers,
  LayoutGrid,
  LayoutList,
  MonitorCheck,
  Search,
  Table2,
  X,
} from "lucide-react";
import { ToolScopeDropdown } from "../../components/ui/ToolScopeDropdown";
import { MetricValue } from "../../components/ui/MetricValue";
import type { SlidingIndicatorStyle } from "../../components/ui/useSlidingIndicator";
import { getLedgerSortLabel, type LedgerSortKey } from "../../components/ledger/ledgerModel";
import type { AccountFilter, ScopedStats } from "../../domain/selectors";
import type { ToolBrandMeta, VisibleToolEntry } from "../../domain/toolRegistry";
import { useI18n } from "../../i18n";
import type { ClientHostStatus, ToolId } from "../../types/qwitch";
import type { AllViewMode, NavSection } from "./types";
export interface AccountsToolbarProps {
  isInitializing: boolean;
  showFilterToolbar: boolean;
  sidebarTools: VisibleToolEntry[];
  activeToolFilter?: ToolId;
  activeToolMeta?: ToolBrandMeta;
  scopedStats: ScopedStats;
  accountCountByTool: Map<string, number>;
  clientStatuses: Record<string, ClientHostStatus>;
  totalAccounts: number;
  onSelectTool: (id: "all" | ToolId) => void;
  searchQuery: string;
  searchInputRef: RefObject<HTMLInputElement>;
  onSearchChange: (value: string) => void;
  nav: NavSection;
  viewMode: AllViewMode;
  shownViewMode: AllViewMode;
  viewModeGroupRef: RefObject<HTMLDivElement>;
  viewModeIndicator: SlidingIndicatorStyle;
  onViewModeChange: (view: AllViewMode) => void;
  ledgerSort: LedgerSortKey;
  onCycleLedgerSort: () => void;
  statusFilter: AccountFilter;
  onStatusFilterChange: (filter: AccountFilter) => void;
  onToggleStatusFilter: (filter: Exclude<AccountFilter, "all">) => void;
}
/**
 * 账号分区吸顶工具区：工具作用域 / 搜索 / 排序 / 视图切换 + 指标条（同时是状态筛选）。
 *
 * 底色刻意不透明：它压在滚动内容之上，半透明毛玻璃会让 Chromium 在每个滚动帧
 * 重新做背景采样 + 高斯模糊，Windows WebView2 上开销最大，而 90% 不透明时视觉几乎无差。
 */
export function AccountsToolbar({
  isInitializing,
  showFilterToolbar,
  sidebarTools,
  activeToolFilter,
  activeToolMeta,
  scopedStats,
  accountCountByTool,
  clientStatuses,
  totalAccounts,
  onSelectTool,
  searchQuery,
  searchInputRef,
  onSearchChange,
  nav,
  viewMode,
  shownViewMode,
  viewModeGroupRef,
  viewModeIndicator,
  onViewModeChange,
  ledgerSort,
  onCycleLedgerSort,
  statusFilter,
  onStatusFilterChange,
  onToggleStatusFilter,
}: AccountsToolbarProps) {
  const { t } = useI18n();
  return (
    <div className="sticky top-0 z-10 space-y-2 border-b border-zinc-200/60 bg-[var(--surface-canvas)] px-4 py-2 dark:border-white/[0.06]">
    {(isInitializing || showFilterToolbar || Boolean(activeToolFilter) || sidebarTools.length > 0) && (
      <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
        <ToolScopeDropdown
          loading={isInitializing}
          tools={sidebarTools}
          activeToolId={activeToolFilter}
          activeToolName={activeToolMeta?.name}
          activeToolCount={scopedStats.total}
          totalCount={totalAccounts}
          accountCountByTool={accountCountByTool}
          clientStatuses={clientStatuses}
          onSelect={onSelectTool}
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
                onChange={(e) => onSearchChange(e.target.value)}
                placeholder={t("dashboard.searchPlaceholder")}
                aria-label={t("dashboard.searchAria")}
                className="field-input w-full py-1 pr-10 pl-8"
              />
              {searchQuery ? (
                <button
                  type="button"
                  onClick={() => onSearchChange("")}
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
                onClick={onCycleLedgerSort}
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
                      "--slide-x": `${viewModeIndicator.left}px`,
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
                    onClick={() => onViewModeChange(v.id)}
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
    className="grid w-full max-w-[1180px] grid-cols-2 divide-y divide-zinc-900/[0.06] overflow-hidden rounded-xl border border-zinc-900/[0.06] bg-white/80 @3xl:grid-cols-4 @3xl:divide-x @3xl:divide-y-0 dark:divide-white/[0.06] dark:border-white/[0.06] dark:bg-white/[0.025]"
  >
    <button
      type="button"
      onClick={() => onStatusFilterChange("all")}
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
      onClick={() => onToggleStatusFilter("active_client")}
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
      onClick={() => onToggleStatusFilter("claimable")}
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
      onClick={() => onToggleStatusFilter("attention")}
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
  );
}
