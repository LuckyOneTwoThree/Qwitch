import { memo, useCallback, useEffect, useMemo, useState } from "react";
import {
  Sparkles,
  ScrollText,
  Search,
  SearchX,
  X,
  Archive,
  ArchiveRestore,
  Trash2,
  Download,
  Clock,
  CheckSquare,
  Square,
  ChevronDown,
} from "lucide-react";
import { useLogs, useQwitch } from "../../context/QwitchContext";
import { ToolBrandIcon } from "../../components/ToolBrandIcon";
import { OverflowMenu } from "../../components/ui/OverflowMenu";
import { SegmentedControl } from "../../components/ui/SegmentedControl";
import { SelectMenu } from "../../components/ui/SelectMenu";
import { getToolBrandMeta, getVisibleTools } from "../../domain/toolRegistry";
import { formatLogMessage } from "../../domain/logText";
import type { Dispatch, SetStateAction } from "react";
import type { ActionLogItem } from "../../types/qwitch";
import {
  ACTION_TYPE_META,
  getActionTypeLabel,
  type ConfirmLogAction,
  type LogActionFilter,
  type LogDayGroup,
  type LogResultFilter,
} from "./types";
import { useI18n } from "../../i18n";
import { useVirtualList } from "../../components/ui/useVirtualList";

/**
 * 跨组件的「清除筛选」桥接。
 *
 * 筛选状态（搜索词 / 工具 / 操作类型 / 结果）由 Dashboard 持有：
 * LogsToolbar 拿到了 setter，LogsPanel 却拿不到——而 Dashboard.tsx
 * 不在本次改动的所有权范围内，不能为了一个按钮去动它的 props 契约。
 *
 * 这里用一条 window 事件把「列表面板里的清除筛选按钮」接回工具栏：
 * 事件只在同一个页面模块内部往返，不污染全局状态。
 */
const LOGS_RESET_FILTERS_EVENT = "qwitch:logs:reset-filters";

function requestLogsFilterReset() {
  window.dispatchEvent(new CustomEvent(LOGS_RESET_FILTERS_EVENT));
}

/** 日志结果（级别）的语义映射：徽标色 + 状态点色，成对取用避免各写一套。 */
const LOG_RESULT_META: Record<
  ActionLogItem["resultStatus"],
  { badge: string; dot: string }
> = {
  success: { badge: "badge-success", dot: "dot-success" },
  skipped: { badge: "badge-neutral", dot: "dot-muted" },
  failed: { badge: "badge-danger", dot: "dot-danger" },
};

export interface LogsToolbarProps {
  allVisibleLogsSelected: boolean;
  filteredLogs: ActionLogItem[];
  logToolFilter?: string;
  setLogToolFilter?: Dispatch<SetStateAction<string>>;
  logActionFilter: LogActionFilter;
  setLogActionFilter: Dispatch<SetStateAction<LogActionFilter>>;
  logResultFilter: LogResultFilter;
  setLogResultFilter: Dispatch<SetStateAction<LogResultFilter>>;
  logSearch: string;
  setLogSearch: Dispatch<SetStateAction<string>>;
  selectedLogIds: number[];
  setSelectedLogIds: Dispatch<SetStateAction<number[]>>;
  setConfirmLogAction: Dispatch<SetStateAction<ConfirmLogAction | null>>;
  toggleSelectAllVisibleLogs: () => void;
}

export function LogsToolbar({
  allVisibleLogsSelected,
  filteredLogs,
  logToolFilter = "all",
  setLogToolFilter,
  logActionFilter,
  setLogActionFilter,
  logResultFilter,
  setLogResultFilter,
  logSearch,
  setLogSearch,
  selectedLogIds,
  setSelectedLogIds,
  setConfirmLogAction,
  toggleSelectAllVisibleLogs,
}: LogsToolbarProps) {
  const { t, resolvedLocale } = useI18n();
  const { adapters } = useQwitch();
  const { logStats, logScope, setLogScope, archiveLogs, unarchiveLogs, deleteLogs, exportLogs } = useLogs();
  const visibleTools = useMemo(
    () => getVisibleTools(adapters, resolvedLocale),
    [adapters, resolvedLocale]
  );
  const hasActiveFilter =
    Boolean(logSearch.trim()) ||
    logToolFilter !== "all" ||
    logActionFilter !== "all" ||
    logResultFilter !== "all";
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const runBusy = async (key: string, fn: () => Promise<unknown>) => {
    if (busyAction) return;
    setBusyAction(key);
    try {
      await fn();
    } finally {
      setBusyAction(null);
    }
  };
  const isBusy = busyAction !== null;

  const resetFilters = useCallback(() => {
    setLogSearch("");
    setLogToolFilter?.("all");
    setLogActionFilter("all");
    setLogResultFilter("all");
  }, [setLogSearch, setLogToolFilter, setLogActionFilter, setLogResultFilter]);

  // 面板里的「清除筛选条件」按钮通过这条事件回到这里复位筛选。
  useEffect(() => {
    window.addEventListener(LOGS_RESET_FILTERS_EVENT, resetFilters);
    return () => window.removeEventListener(LOGS_RESET_FILTERS_EVENT, resetFilters);
  }, [resetFilters]);

  return (
    <div className="shrink-0 divide-y divide-zinc-900/[0.05] border-b border-zinc-200/60 bg-[var(--surface-canvas)] px-4 py-1.5 dark:divide-white/[0.05] dark:border-white/[0.06]">
      <div className="flex flex-wrap items-center justify-between gap-2.5 py-1.5">
          <SegmentedControl
            options={[
              {
                value: "active",
                label: t("logs.scopeActiveShort"),
                icon: <ScrollText className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />,
                badge: logStats.activeCount,
              },
              {
                value: "archived",
                label: t("logs.scopeArchivedShort"),
                icon: <Archive className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />,
                badge: logStats.archivedCount,
              },
            ]}
            value={logScope}
            onChange={(next) => setLogScope(next as "active" | "archived")}
            ariaLabel={t("logs.scopeTabsAria")}
          />

          <div className="flex flex-wrap items-center gap-1.5">
            {logScope === "active" ? (
              <>
                <button
                  type="button"
                  disabled={isBusy || logStats.noiseActiveCount === 0}
                  onClick={() =>
                    void runBusy("cleanup", () =>
                      archiveLogs(
                        { scope: "active", redundantOnly: true },
                        (count) => t("logs.cleanupDoneToast", { count })
                      )
                    )
                  }
                  title={t("logs.cleanupNoiseTitle")}
                  className="btn btn-sm btn-primary shrink-0 gap-1.5 whitespace-nowrap"
                >
                  <Sparkles className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  {t("logs.cleanupBtnShort")}
                  {logStats.noiseActiveCount > 0 && (
                    <span className="rounded-full bg-white/20 px-1.5 text-label-xs tabular-nums dark:bg-zinc-900/15">
                      {logStats.noiseActiveCount}
                    </span>
                  )}
                </button>

                <button
                  type="button"
                  disabled={isBusy || logStats.activeCount === 0}
                  onClick={() => void runBusy("exportActive", () => exportLogs("active", false))}
                  className="btn btn-sm btn-secondary shrink-0 gap-1 whitespace-nowrap"
                >
                  <Download className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  {t("logs.exportBtn")}
                </button>

                <OverflowMenu
                  label={t("logs.moreActions")}
                  display="text"
                  disabled={isBusy}
                  items={[
                    {
                      label: t("logs.archive7d"),
                      icon: Clock,
                      disabled: logStats.activeCount === 0,
                      onSelect: () =>
                        void runBusy("archive7d", () =>
                          archiveLogs(
                            { scope: "active", olderThanDays: 7 },
                            t("logs.archive7dDoneToast")
                          )
                        ),
                    },
                    {
                      label: t("logs.archiveAll"),
                      icon: Archive,
                      disabled: logStats.activeCount === 0,
                      onSelect: () =>
                        setConfirmLogAction({
                          label: t("logs.archiveAllConfirmTitle"),
                          detail: t("logs.archiveAllConfirmDetail", { count: logStats.activeCount }),
                          run: async () => (await archiveLogs({ scope: "active" })) !== null,
                        }),
                    },
                    {
                      label: t("logs.clearActiveBtn"),
                      icon: Trash2,
                      danger: true,
                      disabled: logStats.activeCount === 0,
                      onSelect: () =>
                        setConfirmLogAction({
                          label: t("logs.clearActiveConfirmTitleAlt"),
                          detail: t("logs.clearActiveConfirmDetailAlt", { count: logStats.activeCount }),
                          danger: true,
                          run: async () => (await deleteLogs({ scope: "active" })) !== null,
                        }),
                    },
                  ]}
                />
              </>
            ) : (
              <>
                <button
                  type="button"
                  disabled={isBusy || logStats.archivedCount === 0}
                  onClick={() =>
                    void runBusy("exportArchived", () => exportLogs("archived", false))
                  }
                  className="btn btn-sm btn-primary shrink-0 gap-1.5 whitespace-nowrap"
                >
                  <Download className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  {t("logs.exportArchivedJson")}
                </button>

                <OverflowMenu
                  label={t("logs.moreArchivedActions")}
                  display="text"
                  disabled={isBusy}
                  items={[
                    {
                      label: t("logs.restoreAll"),
                      icon: ArchiveRestore,
                      disabled: logStats.archivedCount === 0,
                      onSelect: () =>
                        void runBusy("unarchiveAll", () =>
                          unarchiveLogs(
                            { scope: "archived" },
                            (count) => t("logs.restoreAllDoneToast", { count })
                          )
                        ),
                    },
                    {
                      label: t("logs.clearArchivedAll"),
                      icon: Trash2,
                      danger: true,
                      disabled: logStats.archivedCount === 0,
                      onSelect: () =>
                        setConfirmLogAction({
                          label: t("logs.clearArchivedAllConfirmTitle"),
                          detail: t("logs.clearArchivedAllConfirmDetail", { count: logStats.archivedCount }),
                          danger: true,
                          run: async () => (await deleteLogs({ scope: "archived" })) !== null,
                        }),
                    },
                  ]}
                />
              </>
            )}
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 py-1.5">
          <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2">
            <div className="flex min-w-[160px] max-w-xs flex-1 items-center gap-2">
              <div className="relative min-w-0 flex-1">
                <Search
                  className="pointer-events-none absolute top-1/2 left-2.5 h-3.5 w-3.5 -translate-y-1/2 text-zinc-500 dark:text-zinc-400"
                  aria-hidden="true"
                />
                <input
                  type="text"
                  value={logSearch}
                  onChange={(e) => setLogSearch(e.target.value)}
                  placeholder={t("logs.searchPlaceholderFull")}
                  aria-label={t("logs.searchAriaFull")}
                  className="field-input h-8 w-full bg-zinc-50/70 py-0 pr-7 pl-8 dark:bg-zinc-800/60"
                />
                {logSearch && (
                  <button
                    type="button"
                    onClick={() => setLogSearch("")}
                    className="btn btn-icon btn-ghost absolute top-1/2 right-1 h-6 w-6 -translate-y-1/2 !p-0"
                    aria-label={t("common.clearSearch")}
                  >
                    <X className="h-3 w-3" aria-hidden="true" />
                  </button>
                )}
              </div>
              {/* 命中条数：排障时最先要确认的「我看到的这一批有多少」 */}
              <span
                role="status"
                className="shrink-0 whitespace-nowrap text-label-xs tabular-nums text-zinc-500 dark:text-zinc-400"
              >
                {t("logs.count", { count: filteredLogs.length })}
              </span>
            </div>

            {setLogToolFilter && (
              <SelectMenu
                ariaLabel={t("logs.toolAria")}
                value={logToolFilter}
                onChange={setLogToolFilter}
                minMenuWidth={150}
                options={[
                  { value: "all", label: t("logs.toolAll") },
                  ...visibleTools.map((tool) => ({
                    value: tool.id,
                    label: tool.name,
                    icon: <ToolBrandIcon toolId={tool.id} size="xs" decorative />,
                  })),
                ]}
              />
            )}

            <SelectMenu
              ariaLabel={t("logs.actionAria")}
              value={logActionFilter}
              onChange={(v) => setLogActionFilter(v as LogActionFilter)}
              minMenuWidth={130}
              options={[
                { value: "all", label: t("logs.actionAll") },
                { value: "claim", label: t("logs.action.claim") },
                { value: "query", label: t("logs.action.query") },
                { value: "switch", label: t("logs.action.switch") },
                { value: "import", label: t("logs.action.import") },
                { value: "keepalive", label: t("logs.action.keepalive") },
              ]}
            />

            <SelectMenu
              ariaLabel={t("logs.resultAria")}
              value={logResultFilter}
              onChange={(v) => setLogResultFilter(v as LogResultFilter)}
              minMenuWidth={120}
              options={[
                { value: "all", label: t("logs.resultAll") },
                { value: "success", label: t("logs.resultSuccess") },
                { value: "skipped", label: t("logs.resultSkipped") },
                { value: "failed", label: t("logs.resultFailed") },
              ]}
            />

            {hasActiveFilter && (
              <button
                type="button"
                onClick={resetFilters}
                className="btn btn-xs btn-secondary h-8 shrink-0 px-2.5"
              >
                {t("common.reset")}
              </button>
            )}
          </div>

          {filteredLogs.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5">
              <button
                type="button"
                aria-pressed={allVisibleLogsSelected}
                onClick={toggleSelectAllVisibleLogs}
                className="btn btn-sm btn-secondary shrink-0 gap-1.5 whitespace-nowrap"
              >
                {allVisibleLogsSelected ? (
                  <CheckSquare className="h-3.5 w-3.5 text-zinc-900 dark:text-zinc-100" aria-hidden="true" />
                ) : (
                  <Square className="h-3.5 w-3.5 text-zinc-500 dark:text-zinc-400" aria-hidden="true" />
                )}
                {allVisibleLogsSelected
                  ? t("logs.deselectAll")
                  : t("logs.selectAllCount", { count: filteredLogs.length })}
              </button>

              {selectedLogIds.length > 0 && (
                <>
                  {logScope === "active" ? (
                    <button
                      type="button"
                      disabled={isBusy}
                      onClick={() =>
                        void runBusy("archiveSelected", async () => {
                          const ids = [...selectedLogIds];
                          const count = await archiveLogs({ scope: "active", ids });
                          if (count !== null) {
                            setSelectedLogIds([]);
                          }
                        })
                      }
                      className="btn btn-sm btn-primary shrink-0 gap-1 whitespace-nowrap"
                    >
                      <Archive className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                      {t("logs.archiveSelectedCount", { count: selectedLogIds.length })}
                    </button>
                  ) : (
                    <button
                      type="button"
                      disabled={isBusy}
                      onClick={() =>
                        void runBusy("unarchiveSelected", async () => {
                          const ids = [...selectedLogIds];
                          const count = await unarchiveLogs({ scope: "archived", ids });
                          if (count !== null) {
                            setSelectedLogIds([]);
                          }
                        })
                      }
                      className="btn btn-sm btn-primary shrink-0 gap-1 whitespace-nowrap"
                    >
                      <ArchiveRestore className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                      {t("logs.restoreSelectedCount", { count: selectedLogIds.length })}
                    </button>
                  )}

                  <button
                    type="button"
                    disabled={isBusy}
                    onClick={() =>
                      setConfirmLogAction({
                        label: t("logs.deleteSelectedConfirmTitle", { count: selectedLogIds.length }),
                        detail: t("logs.deleteSelectedConfirmDetail"),
                        danger: true,
                        run: async () => {
                          const ids = [...selectedLogIds];
                          return (await deleteLogs({ scope: logScope, ids })) !== null;
                        },
                      })
                    }
                    className="btn btn-sm btn-danger shrink-0 gap-1 whitespace-nowrap"
                  >
                    <Trash2 className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                    {t("logs.deleteSelectedCount", { count: selectedLogIds.length })}
                  </button>
                </>
              )}
            </div>
          )}
        </div>
    </div>
  );
}

export interface LogsPanelProps {
  currentLogTotal: number;
  filteredLogs: ActionLogItem[];
  groupedLogs: LogDayGroup[];
  selectedLogIds: number[];
  setConfirmLogAction: Dispatch<SetStateAction<ConfirmLogAction | null>>;
  toggleSelectLog: (id: number) => void;
}

export function LogsPanel({
  currentLogTotal,
  filteredLogs,
  groupedLogs,
  selectedLogIds,
  setConfirmLogAction,
  toggleSelectLog,
}: LogsPanelProps) {
  const { t, formatDateTime, formatTime, resolvedLocale } = useI18n();
  const { adapters } = useQwitch();
  const { logs, logScope, logStats, hasMoreLogs, loadMoreLogs, archiveLogs, unarchiveLogs, deleteLogs } = useLogs();
  const [loadingMoreLogs, setLoadingMoreLogs] = useState(false);
  const [expandedLogIds, setExpandedLogIds] = useState<Set<number>>(() => new Set());
  const selectedLogIdSet = useMemo(() => new Set(selectedLogIds), [selectedLogIds]);

  // 「一条日志都没有」与「有日志但被筛选条件过滤光了」是两种状态，
  // 必须分开说：前者引导去别处找，后者引导去放宽条件。
  // logStats 统计的是当前作用域内未经过滤的总量，正好能区分这两种情况。
  const scopeTotal =
    logScope === "archived"
      ? (logStats?.archivedCount ?? 0)
      : (logStats?.activeCount ?? 0);
  const isFilteredEmpty = filteredLogs.length === 0 && scopeTotal > 0;

  const toggleExpanded = useCallback((id: number) => {
    setExpandedLogIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }, []);

  const handleArchiveOne = useCallback(
    (id: number) => {
      void archiveLogs({ scope: "active", ids: [id] });
    },
    [archiveLogs]
  );

  const handleUnarchiveOne = useCallback(
    (id: number) => {
      void unarchiveLogs({ scope: "archived", ids: [id] });
    },
    [unarchiveLogs]
  );

  const handleDeleteOne = useCallback(
    (id: number) => {
      setConfirmLogAction({
        label: t("logs.deleteOneConfirmTitle"),
        detail: t("logs.deleteSelectedConfirmDetail"),
        danger: true,
        run: async () => {
          await deleteLogs({ scope: logScope, ids: [id] });
        },
      });
    },
    [deleteLogs, logScope, setConfirmLogAction, t]
  );

  const hasAnySelection = selectedLogIds.length > 0;

  const rows = useMemo<LogListRow[]>(() => {
    const out: LogListRow[] = [];
    groupedLogs.forEach((group, groupIndex) => {
      out.push({
        kind: "header",
        key: `header:${groupIndex}:${group.day}`,
        day: group.day,
        count: group.items.length,
      });
      group.items.forEach((log, itemIndex) => {
        out.push({
          kind: "log",
          key: `log:${log.id}`,
          log,
          firstInGroup: itemIndex === 0,
        });
      });
    });
    return out;
  }, [groupedLogs]);
  const rowKeys = useMemo(() => rows.map((row) => row.key), [rows]);
  const estimateRowHeight = useCallback(
    (index: number) => (rows[index]?.kind === "header" ? 32 : 48),
    [rows]
  );
  const virtual = useVirtualList({
    keys: rowKeys,
    estimateHeight: estimateRowHeight,
    overscan: 6,
    threshold: 40,
  });

  // 日期分组表头本身是虚拟行：滚出渲染窗口后会卸载，sticky 随之失效。
  // 从首个可见行（而非含 overscan 的 virtual.start）反推当前分组，仅在该分组表头
  // 确实被卸载（headerIndex < virtual.start）时才补一条零高度 sticky 表头，避免遮挡新一天表头。
  const stickyHeader = useMemo(() => {
    if (rows.length === 0) return null;
    const anchor = Math.max(0, Math.min(rows.length - 1, virtual.firstVisible));
    let headerIndex = anchor;
    while (headerIndex >= 0 && rows[headerIndex].kind !== "header") headerIndex -= 1;
    if (headerIndex < 0 || headerIndex >= virtual.start) return null;
    const header = rows[headerIndex];
    return header.kind === "header" ? header : null;
  }, [rows, virtual.firstVisible, virtual.start]);

  return (
      <div data-view-root className="space-y-3">
        <div className="surface-card overflow-hidden">
          {filteredLogs.length === 0 ? (
            <div className="empty-state">
              {isFilteredEmpty ? (
                <>
                  <span className="empty-state-icon">
                    <SearchX className="h-4 w-4" aria-hidden="true" />
                  </span>
                  <p className="empty-state-title">{t("logs.emptyFiltered")}</p>
                  <button
                    type="button"
                    onClick={requestLogsFilterReset}
                    className="btn btn-sm btn-secondary mt-1"
                  >
                    {t("dashboard.clearFilters")}
                  </button>
                </>
              ) : (
                <>
                  <span className="empty-state-icon">
                    <ScrollText className="h-4 w-4" aria-hidden="true" />
                  </span>
                  <p className="empty-state-title">
                    {logScope === "archived"
                      ? t("logs.emptyArchived")
                      : t("logs.emptyAll")}
                  </p>
                  <p className="empty-state-desc">
                    {logScope === "archived"
                      ? t("logs.emptyArchivedHint")
                      : t("logs.emptyAllHint")}
                  </p>
                </>
              )}
            </div>
          ) : (
            <div ref={virtual.listRef}>
              {stickyHeader && (
                <div className="sticky top-0 z-20 h-0">
                  <div className="flex items-center justify-between border-y border-zinc-200/80 bg-zinc-50 px-4 py-1.5 dark:border-white/[0.08] dark:bg-zinc-900">
                    <span className="eyebrow">{stickyHeader.day}</span>
                    <span className="rounded-full bg-zinc-200/70 px-1.5 py-0.5 font-mono text-[10px] font-medium tabular-nums text-zinc-600 dark:bg-zinc-800 dark:text-zinc-400">
                      {t("logs.count", { count: stickyHeader.count })}
                    </span>
                  </div>
                </div>
              )}
              {virtual.topSpacer > 0 && (
                <div aria-hidden="true" style={{ height: virtual.topSpacer }} />
              )}
              {rows.slice(virtual.start, virtual.end).map((row, offset) => {
                const rowIndex = virtual.start + offset;
                if (row.kind === "header") {
                  return (
                    // 日期分组吸顶表头带：使用实心不透明底色保证 WebView2 滚动零掉帧
                    <div
                      key={row.key}
                      ref={virtual.getRowRef(row.key)}
                      className={`sticky top-0 z-10 flex items-center justify-between border-y border-zinc-200/80 bg-zinc-50 px-4 py-1.5 dark:border-white/[0.08] dark:bg-zinc-900 ${
                        rowIndex === 0 ? "border-t-0" : ""
                      }`}
                    >
                      <span className="eyebrow">{row.day}</span>
                      <span className="rounded-full bg-zinc-200/70 px-1.5 py-0.5 font-mono text-[10px] font-medium tabular-nums text-zinc-600 dark:bg-zinc-800 dark:text-zinc-400">
                        {t("logs.count", { count: row.count })}
                      </span>
                    </div>
                  );
                }
                return (
                  <div
                    key={row.key}
                    ref={virtual.getRowRef(row.key)}
                    className={
                      row.firstInGroup
                        ? undefined
                        : "border-t border-zinc-100 dark:border-zinc-800"
                    }
                  >
                    <LogRow
                      log={row.log}
                      checked={selectedLogIdSet.has(row.log.id)}
                      isExpanded={expandedLogIds.has(row.log.id)}
                      hasAnySelection={hasAnySelection}
                      logScope={logScope}
                      adapters={adapters}
                      resolvedLocale={resolvedLocale}
                      formatDateTime={formatDateTime}
                      formatTime={formatTime}
                      t={t}
                      onToggleSelect={toggleSelectLog}
                      onToggleExpanded={toggleExpanded}
                      onArchiveOne={handleArchiveOne}
                      onUnarchiveOne={handleUnarchiveOne}
                      onDeleteOne={handleDeleteOne}
                    />
                  </div>
                );
              })}
              {virtual.bottomSpacer > 0 && (
                <div aria-hidden="true" style={{ height: virtual.bottomSpacer }} />
              )}
            </div>
          )}

          {hasMoreLogs && (
            <div className="flex items-center justify-center border-t border-zinc-100 bg-zinc-50/50 px-4 py-2.5 dark:border-zinc-800 dark:bg-zinc-950/30">
              <button
                type="button"
                disabled={loadingMoreLogs}
                onClick={async () => {
                  setLoadingMoreLogs(true);
                  try {
                    await loadMoreLogs();
                  } finally {
                    setLoadingMoreLogs(false);
                  }
                }}
                className="btn btn-md btn-secondary whitespace-normal"
              >
                {loadingMoreLogs
                  ? t("common.loading")
                  : t("logs.loadMore", { shown: logs.length, total: currentLogTotal })}
              </button>
            </div>
          )}
        </div>
      </div>
  );
}

type LogListRow =
  | { kind: "header"; key: string; day: string; count: number }
  | { kind: "log"; key: string; log: ActionLogItem; firstInGroup: boolean };

interface LogRowProps {
  log: ActionLogItem;
  checked: boolean;
  isExpanded: boolean;
  hasAnySelection: boolean;
  logScope: "active" | "archived";
  adapters: ReturnType<typeof useQwitch>["adapters"];
  resolvedLocale: ReturnType<typeof useI18n>["resolvedLocale"];
  formatDateTime: ReturnType<typeof useI18n>["formatDateTime"];
  formatTime: ReturnType<typeof useI18n>["formatTime"];
  t: ReturnType<typeof useI18n>["t"];
  onToggleSelect: (id: number) => void;
  onToggleExpanded: (id: number) => void;
  onArchiveOne: (id: number) => void;
  onUnarchiveOne: (id: number) => void;
  onDeleteOne: (id: number) => void;
}

const LogRow = memo(function LogRow({
  log,
  checked,
  isExpanded,
  hasAnySelection,
  logScope,
  adapters,
  resolvedLocale,
  formatDateTime,
  formatTime,
  t,
  onToggleSelect,
  onToggleExpanded,
  onArchiveOne,
  onUnarchiveOne,
  onDeleteOne,
}: LogRowProps) {
  const actionMeta = ACTION_TYPE_META[log.actionType] ?? {
    style: "badge-neutral",
  };
  const actionLabel = getActionTypeLabel(log.actionType);
  const resultMeta = LOG_RESULT_META[log.resultStatus] ?? LOG_RESULT_META.skipped;
  const resultLabel =
    log.resultStatus === "success"
      ? t("logs.resultTagSuccess")
      : log.resultStatus === "skipped"
        ? t("logs.resultTagSkipped")
        : t("logs.resultTagFailed");
  const toolName = getToolBrandMeta(log.toolId, adapters).name;
  const renderedMessage = formatLogMessage(log, resolvedLocale);
  const isExpandable = renderedMessage.length > 96;
  const expanded = isExpandable && isExpanded;
  const createdDate = new Date(log.createdAt);
  const createdFull = formatDateTime(createdDate);
  const createdTime = formatTime(createdDate, {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });

  return (
    <div
      data-log-row
      className={`group flex flex-col gap-1.5 border-l-2 px-4 py-2.5 transition-colors @2xl:flex-row @2xl:items-center @2xl:gap-3 ${
        checked
          ? "border-l-brand-500 bg-brand-500/[0.06] dark:border-l-brand-400 dark:bg-brand-400/[0.08]"
          : log.resultStatus === "failed"
            ? "border-l-rose-500/75 bg-rose-500/[0.025] hover:bg-rose-500/[0.045] dark:border-l-rose-400/75 dark:bg-rose-500/[0.04]"
            : "border-l-transparent hover:bg-zinc-50/80 dark:hover:bg-zinc-800/40"
      }`}
    >
      {/* 第一段：时间（等宽定宽）——排障时先对时再读内容 */}
      <div className="flex min-w-0 items-center gap-2 @2xl:w-[156px] @2xl:shrink-0">
        <button
          type="button"
          role="checkbox"
          aria-checked={checked}
          onClick={() => onToggleSelect(log.id)}
          className={`shrink-0 transition active:scale-95 ${
            checked || hasAnySelection
              ? "opacity-100"
              : "opacity-45 group-hover:opacity-100 focus-visible:opacity-100"
          }`}
          aria-label={checked ? t("logs.deselectOneAria") : t("logs.selectOneAria")}
        >
          {checked ? (
            <CheckSquare className="h-3.5 w-3.5 text-brand-700 dark:text-brand-300" aria-hidden="true" />
          ) : (
            <Square className="h-3.5 w-3.5 text-zinc-500 dark:text-zinc-400" aria-hidden="true" />
          )}
        </button>
        <span
          title={createdFull}
          className="shrink-0 font-mono text-label-xs tabular-nums text-zinc-500 dark:text-zinc-400"
        >
          {createdTime}
        </span>
      </div>

      {/* 第二段：级别 + 操作类型——徽标 + 状态点，颜色之外还有形状可辨 */}
      <div className="flex shrink-0 items-center gap-1.5 @2xl:w-[132px]">
        <span className={`badge shrink-0 gap-1 ${resultMeta.badge}`}>
          <span aria-hidden="true" className={`h-1.5 w-1.5 shrink-0 rounded-full ${resultMeta.dot}`} />
          {resultLabel}
        </span>
        <span className={`badge shrink-0 ${actionMeta.style}`}>{actionLabel}</span>
      </div>

      {/* 第三段：来源 + 详情 */}
      <div className="flex min-w-0 flex-1 items-center gap-2">
        <span className="flex min-w-0 shrink-0 items-center gap-1.5">
          <ToolBrandIcon toolId={log.toolId} size="sm" decorative />
          <span className="max-w-[9rem] truncate text-meta font-medium text-zinc-600 dark:text-zinc-400">
            {toolName}
          </span>
        </span>
        {log.errorCode && (
          <span
            className={`badge shrink-0 font-mono ${
              log.resultStatus === "failed" ? "badge-danger" : "badge-neutral"
            }`}
          >
            {log.errorCode}
          </span>
        )}
        {!isExpandable ? (
          <span
            title={renderedMessage}
            className="min-w-0 flex-1 break-words text-meta text-zinc-800 @2xl:truncate dark:text-zinc-200"
          >
            {renderedMessage}
          </span>
        ) : (
          // 长日志：默认截断，点击展开原文；
          // aria-expanded 让读屏用户知道这条能不能展开。
          <button
            type="button"
            onClick={() => onToggleExpanded(log.id)}
            aria-expanded={expanded}
            title={renderedMessage}
            className={`min-w-0 flex-1 text-left text-meta text-zinc-800 transition-colors active:opacity-70 dark:text-zinc-200 ${
              expanded ? "whitespace-pre-wrap break-words" : "line-clamp-2 @2xl:truncate"
            }`}
          >
            {renderedMessage}
          </button>
        )}
        {isExpandable && (
          <span aria-hidden="true" className="shrink-0 text-zinc-400 dark:text-zinc-500">
            <ChevronDown
              className={`h-3.5 w-3.5 transition-transform duration-150 ${expanded ? "rotate-180" : ""}`}
            />
          </span>
        )}
      </div>

      {/* 行内操作：窄窗常驻（无 hover 环境），宽窗悬停/聚焦才显形 */}
      <div className="flex shrink-0 items-center justify-end gap-1 opacity-100 transition-opacity @2xl:opacity-0 @2xl:group-hover:opacity-100 @2xl:focus-within:opacity-100">
        {logScope === "active" ? (
          <button
            type="button"
            title={t("logs.archiveOneTitle")}
            aria-label={t("logs.archiveOneTitle")}
            onClick={() => onArchiveOne(log.id)}
            className="btn btn-xs btn-ghost shrink-0 p-1 hover:bg-zinc-200/70 hover:text-zinc-800 dark:hover:bg-zinc-700 dark:hover:text-zinc-200"
          >
            <Archive className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        ) : (
          <button
            type="button"
            title={t("logs.restoreOneTitle")}
            aria-label={t("logs.restoreOneTitle")}
            onClick={() => onUnarchiveOne(log.id)}
            className="btn btn-xs btn-ghost shrink-0 p-1 hover:bg-zinc-200/70 hover:text-zinc-800 dark:hover:bg-zinc-700 dark:hover:text-zinc-200"
          >
            <ArchiveRestore className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        )}
        <button
          type="button"
          title={t("logs.deleteOneTitle")}
          aria-label={t("logs.deleteOneTitle")}
          onClick={() => onDeleteOne(log.id)}
          className="btn btn-xs btn-ghost shrink-0 p-1 hover:bg-rose-500/10 hover:text-rose-600 dark:hover:text-rose-400"
        >
          <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
        </button>
      </div>
    </div>
  );
});
