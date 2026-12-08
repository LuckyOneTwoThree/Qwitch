import { useMemo, useRef, useState } from "react";
import { Sparkles, ScrollText, Search, X, Archive, ArchiveRestore, Trash2, Download, Clock, CheckSquare, Square } from "lucide-react";
import { useQwitch } from "../../context/QwitchContext";
import { ToolBrandIcon } from "../../components/ToolBrandIcon";
import { OverflowMenu } from "../../components/ui/OverflowMenu";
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
import { useStaggerEntrance } from "../../components/ui/gsap";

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
  const { adapters, logStats, logScope, setLogScope, archiveLogs, unarchiveLogs, deleteLogs, exportLogs } = useQwitch();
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

  return (
    <div className="shrink-0 divide-y divide-zinc-900/[0.05] border-b border-zinc-200/60 bg-[#f4f6f8]/90 px-4 py-1.5 backdrop-blur-md dark:divide-white/[0.05] dark:border-white/[0.06] dark:bg-[#0b0c0f]/90">
      <div className="flex flex-wrap items-center justify-between gap-2.5 py-1.5">
          <div
            role="group"
            aria-label={t("logs.scopeTabsAria")}
            className="inline-flex rounded-xl bg-zinc-100/80 p-0.5 dark:bg-white/[0.05]"
          >
            <button
              type="button"
              aria-pressed={logScope === "active"}
              onClick={() => setLogScope("active")}
              className={`chip gap-1.5 text-xs ${
                logScope === "active" ? "chip-active" : ""
              }`}
            >
              <ScrollText className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              {t("logs.scopeActiveShort")}
              <span
                className={`rounded-full px-1.5 py-0.5 text-[11px] tabular-nums ${
                  logScope === "active"
                    ? "bg-white/20 text-white dark:bg-zinc-900/15 dark:text-zinc-900"
                    : "bg-zinc-200/70 text-zinc-700 dark:bg-zinc-800 dark:text-zinc-300"
                }`}
              >
                {logStats.activeCount}
              </span>
            </button>
            <button
              type="button"
              aria-pressed={logScope === "archived"}
              onClick={() => setLogScope("archived")}
              className={`chip gap-1.5 text-xs ${
                logScope === "archived" ? "chip-active" : ""
              }`}
            >
              <Archive className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              {t("logs.scopeArchivedShort")}
              <span
                className={`rounded-full px-1.5 py-0.5 text-[11px] tabular-nums ${
                  logScope === "archived"
                    ? "bg-white/20 text-white dark:bg-zinc-900/15 dark:text-zinc-900"
                    : "bg-zinc-200/70 text-zinc-700 dark:bg-zinc-800 dark:text-zinc-300"
                }`}
              >
                {logStats.archivedCount}
              </span>
            </button>
          </div>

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
                    <span className="rounded-full bg-white/20 px-1.5 text-[11px] tabular-nums dark:bg-zinc-900/15">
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
            <div className="relative min-w-[160px] flex-1 max-w-xs">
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
                onClick={() => {
                  setLogSearch("");
                  setLogToolFilter?.("all");
                  setLogActionFilter("all");
                  setLogResultFilter("all");
                }}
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
  const { adapters, logs, logScope, hasMoreLogs, loadMoreLogs, archiveLogs, unarchiveLogs, deleteLogs } = useQwitch();
  const [loadingMoreLogs, setLoadingMoreLogs] = useState(false);
  const selectedLogIdSet = useMemo(() => new Set(selectedLogIds), [selectedLogIds]);
  const logListRef = useRef<HTMLDivElement | null>(null);
  // 日志行按序入场：切换筛选后新结果依次淡入，
  // 让「换了一批日志」有连续感而不是整块闪一下。
  useStaggerEntrance(logListRef, "[data-log-row]", filteredLogs.length, { limit: 10 });
  return (
      <div data-view-root className="space-y-3">
        <div className="surface-card overflow-hidden">
          {filteredLogs.length === 0 ? (
            <div className="px-6 py-12 text-center">
              <div className="text-xs font-medium text-zinc-700 dark:text-zinc-300">
                {logScope === "archived"
                  ? t("logs.emptyArchived")
                  : t("logs.emptyFiltered")}
              </div>
              <p className="mt-1 text-xs text-zinc-500 dark:text-zinc-400">
                {logScope === "archived"
                  ? t("logs.emptyArchivedHint")
                  : t("logs.emptyAllHint")}
              </p>
            </div>
          ) : (
            <div ref={logListRef}>
              {groupedLogs.map((group, idx) => (
                <div key={group.day}>
                  <div
                    className={`flex items-center justify-between border-y border-zinc-100 bg-zinc-50/80 px-4 py-1.5 text-xs font-medium text-zinc-600 dark:border-zinc-800 dark:bg-zinc-950/40 dark:text-zinc-400 ${
                      idx === 0 ? "border-t-0" : ""
                    }`}
                  >
                    <span>{group.day}</span>
                    <span className="tabular-nums text-zinc-500 dark:text-zinc-400">
                      {t("logs.count", { count: group.items.length })}
                    </span>
                  </div>
                  <div className="divide-y divide-zinc-100 dark:divide-zinc-800">
                    {group.items.map((log) => {
                      const actionMeta = ACTION_TYPE_META[log.actionType] ?? {
                        style: "badge-neutral",
                      };
                      const actionLabel = getActionTypeLabel(log.actionType);
                      const toolName = getToolBrandMeta(log.toolId, adapters).name;
                      const checked = selectedLogIdSet.has(log.id);
                      const createdDate = new Date(log.createdAt);
                      const createdFull = formatDateTime(createdDate);
                      const createdTime = formatTime(createdDate, {
                        hour: "2-digit",
                        minute: "2-digit",
                        second: "2-digit",
                      });
                      return (
                        <div
                          key={log.id}
                          data-log-row
                          className={`group flex flex-col gap-1.5 px-4 py-2.5 text-xs transition @2xl:flex-row @2xl:items-center @2xl:justify-between @2xl:gap-3 ${
                            checked
                              ? "bg-brand-500/[0.06] dark:bg-brand-400/[0.08]"
                              : "hover:bg-zinc-50/80 dark:hover:bg-zinc-800/40"
                          }`}
                        >
                          <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-2.5 gap-y-1.5 @2xl:flex-nowrap">
                            <button
                              type="button"
                              role="checkbox"
                              aria-checked={checked}
                              onClick={() => toggleSelectLog(log.id)}
                              className={`shrink-0 transition ${
                                checked || selectedLogIds.length > 0
                                  ? "opacity-100"
                                  : "opacity-45 group-hover:opacity-100 focus-visible:opacity-100"
                              }`}
                              aria-label={
                                checked
                                  ? t("logs.deselectOneAria")
                                  : t("logs.selectOneAria")
                              }
                            >
                              {checked ? (
                                <CheckSquare className="h-3.5 w-3.5 text-brand-700 dark:text-brand-300" aria-hidden="true" />
                              ) : (
                                <Square className="h-3.5 w-3.5 text-zinc-500 dark:text-zinc-400" aria-hidden="true" />
                              )}
                            </button>
                            <ToolBrandIcon toolId={log.toolId} size="sm" decorative />
                            <span
                              className={`badge shrink-0 ${actionMeta.style}`}
                            >
                              {actionLabel}
                            </span>
                            <span
                              className={`badge shrink-0 ${
                                log.resultStatus === "success"
                                  ? "bg-emerald-500/12 text-emerald-800 dark:text-emerald-300"
                                  : log.resultStatus === "skipped"
                                    ? "badge-neutral"
                                    : "bg-rose-500/12 text-rose-800 dark:text-rose-300"
                              }`}
                            >
                              {log.resultStatus === "success"
                                ? t("logs.resultTagSuccess")
                                : log.resultStatus === "skipped"
                                  ? t("logs.resultTagSkipped")
                                  : t("logs.resultTagFailed")}
                            </span>
                            <span className="shrink-0 whitespace-nowrap font-medium text-zinc-600 dark:text-zinc-400">
                              {toolName}
                            </span>
                            {log.errorCode && (
                              <span
                                className={`badge shrink-0 font-mono ${
                                  log.resultStatus === "failed"
                                    ? "bg-rose-500/12 text-rose-700 dark:text-rose-300"
                                    : "badge-neutral"
                                }`}
                              >
                                {log.errorCode}
                              </span>
                            )}
                            {(() => {
                              const renderedMessage = formatLogMessage(log, resolvedLocale);
                              return (
                                <span
                                  title={renderedMessage}
                                  className="w-full break-words text-zinc-800 @2xl:w-auto @2xl:min-w-0 @2xl:flex-1 @2xl:truncate dark:text-zinc-200"
                                >
                                  {renderedMessage}
                                </span>
                              );
                            })()}
                          </div>

                          <div className="flex shrink-0 items-center justify-end gap-2">
                            <span
                              title={createdFull}
                              className="font-mono text-[11px] text-zinc-500 tabular-nums dark:text-zinc-400"
                            >
                              {createdTime}
                            </span>
                            <div className="flex items-center gap-1 opacity-0 transition group-hover:opacity-100 focus-within:opacity-100">
                              {logScope === "active" ? (
                                <button
                                  type="button"
                                  title={t("logs.archiveOneTitle")}
                                  aria-label={t("logs.archiveOneTitle")}
                                  onClick={() =>
                                    void archiveLogs({ scope: "active", ids: [log.id] })
                                  }
                                  className="btn btn-xs btn-ghost shrink-0 p-1 hover:bg-zinc-200/70 hover:text-zinc-800 dark:hover:bg-zinc-700 dark:hover:text-zinc-200"
                                >
                                  <Archive className="h-3.5 w-3.5" aria-hidden="true" />
                                </button>
                              ) : (
                                <button
                                  type="button"
                                  title={t("logs.restoreOneTitle")}
                                  aria-label={t("logs.restoreOneTitle")}
                                  onClick={() =>
                                    void unarchiveLogs({ scope: "archived", ids: [log.id] })
                                  }
                                  className="btn btn-xs btn-ghost shrink-0 p-1 hover:bg-zinc-200/70 hover:text-zinc-800 dark:hover:bg-zinc-700 dark:hover:text-zinc-200"
                                >
                                  <ArchiveRestore className="h-3.5 w-3.5" aria-hidden="true" />
                                </button>
                              )}
                              <button
                                type="button"
                                title={t("logs.deleteOneTitle")}
                                aria-label={t("logs.deleteOneTitle")}
                                onClick={() =>
                                  setConfirmLogAction({
                                    label: t("logs.deleteOneConfirmTitle"),
                                    detail: t("logs.deleteSelectedConfirmDetail"),
                                    danger: true,
                                    run: async () => {
                                      await deleteLogs({ scope: logScope, ids: [log.id] });
                                    },
                                  })
                                }
                                className="btn btn-xs btn-ghost shrink-0 p-1 hover:bg-rose-500/10 hover:text-rose-600 dark:hover:text-rose-400"
                              >
                                <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                              </button>
                            </div>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                </div>
              ))}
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
