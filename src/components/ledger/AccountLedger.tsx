import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowLeftRight,
  Check,
  Loader2,
  MoreHorizontal,
  PanelRightOpen,
  PauseCircle,
  PlayCircle,
  RefreshCw,
  Sparkles,
  Trash2,
} from "lucide-react";
import type { AccountSummary } from "../../types/qwitch";
import { useFeedback, useQwitch } from "../../context/QwitchContext";
import { ToolBrandIcon } from "../ToolBrandIcon";
import { OverflowMenu } from "../ui/OverflowMenu";
import { ConfirmDialog } from "../ui/ConfirmDialog";
import { DoubaoManualClaimModal } from "../DoubaoManualClaimModal";
import { useVirtualList } from "../ui/useVirtualList";
import { isManualClaimOnlyTool } from "../../domain/selectors";
import { formatRelativeSyncTime, isSnapshotStale } from "../../domain/time";
import { useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import { localizedQuotaUnit } from "../../domain/quotaText";
import { accountDisplayLabel } from "../../domain/accountLabel";
import {
  LEDGER_TONE_DOT,
  LEDGER_TONE_TEXT,
  claimAvailability,
  formatQuotaNumber,
  getLedgerSortLabel,
  sortLedgerAccounts,
  toQuotaView,
  toStatusView,
  toolNameOf,
  waterTone,
  type LedgerSortKey,
} from "./ledgerModel";

const TONE_TEXT = LEDGER_TONE_TEXT;
const TONE_DOT = LEDGER_TONE_DOT;

export interface AccountLedgerProps {
  /** 已做作用域与搜索/状态过滤，未排序 */
  accounts: AccountSummary[];
  sort: LedgerSortKey;
  onSortChange: (sort: LedgerSortKey) => void;
  selectedIds: Set<string>;
  onSelectedIdsChange: (next: Set<string>) => void;
  /** 打开账号详情抽屉 */
  onOpenDetail?: (account: AccountSummary) => void;
  /** 已选但不在当前筛选里的数量，用于批量条提示 */
  hiddenSelectedCount?: number;
  /** 仪表盘「需手动领取」跳转定位时的短暂高亮行 */
  highlightedAccountId?: string | null;
}

export function AccountLedger({
  accounts,
  sort,
  onSortChange,
  selectedIds,
  onSelectedIdsChange,
  onOpenDetail,
  hiddenSelectedCount = 0,
  highlightedAccountId = null,
}: AccountLedgerProps) {
  const {
    adapters,
    clientStatuses,
    refreshAccountQuota,
    refreshAccountQuotas,
    claimDailyBatch,
    requestColdSwitch,
    toggleAccountDisabled,
    toggleAccountsDisabled,
    deleteAccount,
    launchToolClient,
  } = useQwitch();
  const { batchProgress } = useFeedback();

  const [busyIds, setBusyIds] = useState<Set<string>>(new Set());
  const { t, tn } = useI18n();
  const [batchRefreshing, setBatchRefreshing] = useState(false);
  const [activeIndex, setActiveIndex] = useState(0);
  const [deleteTarget, setDeleteTarget] = useState<AccountSummary | null>(null);
  const [manualClaimTarget, setManualClaimTarget] = useState<AccountSummary | null>(null);
  const rowElementsRef = useRef(new Map<string, HTMLDivElement>());
  const rowRefCallbacksRef = useRef(new Map<string, (el: HTMLDivElement | null) => void>());
  const pendingFocusIndexRef = useRef<number | null>(null);
  const lastClickedIndex = useRef<number | null>(null);

  const rows = useMemo(() => sortLedgerAccounts(accounts, sort), [accounts, sort]);
  const rowKeys = useMemo(() => rows.map((row) => row.id), [rows]);
  const virtual = useVirtualList({
    keys: rowKeys,
    estimateHeight: 48,
    fixedHeight: true,
    overscan: 6,
    threshold: 30,
  });
  const registerRow = virtual.getRowRef;
  const scrollToIndex = virtual.scrollToIndex;
  const activeRowVisible = activeIndex >= virtual.start && activeIndex < virtual.end;
  const getRowRef = useCallback(
    (accountId: string) => {
      const cache = rowRefCallbacksRef.current;
      const cached = cache.get(accountId);
      if (cached) return cached;
      const callback = (el: HTMLDivElement | null) => {
        if (el) rowElementsRef.current.set(accountId, el);
        else rowElementsRef.current.delete(accountId);
        registerRow(accountId)(el);
      };
      cache.set(accountId, callback);
      return callback;
    },
    [registerRow]
  );
  const batchRunning = Boolean(batchProgress?.running) || batchRefreshing;

  // 行数是变动的（筛选/作用域切换）；若 activeIndex 越界，就没有任何一行带 tabIndex=0，
  // 整个表格会从 Tab 序列里消失。这里随行数收敛。
  useEffect(() => {
    setActiveIndex((i) => (rows.length === 0 ? 0 : Math.min(i, rows.length - 1)));
  }, [rows.length]);

  const markBusy = (ids: string[], busy: boolean) => {
    setBusyIds((prev) => {
      const next = new Set(prev);
      for (const id of ids) {
        if (busy) next.add(id);
        else next.delete(id);
      }
      return next;
    });
  };

  const [bulkBusy, setBulkBusy] = useState(false);

  const runForAccount = useCallback(
    async (account: AccountSummary, run: () => Promise<void>) => {
      markBusy([account.id], true);
      try {
        await run();
      } finally {
        markBusy([account.id], false);
      }
    },
    []
  );

  const toggleOne = useCallback(
    (id: string) => {
      const next = new Set(selectedIds);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      onSelectedIdsChange(next);
    },
    [selectedIds, onSelectedIdsChange]
  );

  const selectRange = useCallback(
    (from: number, to: number) => {
      const [lo, hi] = from <= to ? [from, to] : [to, from];
      const next = new Set(selectedIds);
      for (let i = lo; i <= hi; i += 1) {
        const acc = rows[i];
        if (acc) next.add(acc.id);
      }
      onSelectedIdsChange(next);
    },
    [rows, selectedIds, onSelectedIdsChange]
  );

  const handleSelectClick = (index: number, event: React.MouseEvent) => {
    const acc = rows[index];
    if (!acc) return;
    if (event.shiftKey && lastClickedIndex.current !== null) {
      selectRange(lastClickedIndex.current, index);
    } else {
      toggleOne(acc.id);
      lastClickedIndex.current = index;
    }
    setActiveIndex(index);
  };

  const focusRow = (index: number) => {
    const clamped = Math.max(0, Math.min(rows.length - 1, index));
    setActiveIndex(clamped);
    pendingFocusIndexRef.current = clamped;
    virtual.scrollToIndex(clamped, "nearest");
  };

  // 虚拟化后目标行可能尚未挂载：等滚动窗口更新、行渲染出来后再聚焦。
  useEffect(() => {
    const pending = pendingFocusIndexRef.current;
    if (pending === null) return;
    if (rows.length === 0) {
      pendingFocusIndexRef.current = null;
      return;
    }
    const target = rows[pending];
    if (!target) return;
    const el = rowElementsRef.current.get(target.id);
    if (el) {
      el.focus();
      pendingFocusIndexRef.current = null;
    }
  }, [activeIndex, rows, virtual.start, virtual.end]);

  // 手动领取跳转：目标行可能不在当前虚拟窗口内，先滚动到它所在位置再高亮。
  useEffect(() => {
    if (!highlightedAccountId) return;
    const index = rows.findIndex((row) => row.id === highlightedAccountId);
    if (index < 0) return;
    scrollToIndex(index, "center");
  }, [highlightedAccountId, rows, scrollToIndex]);

  const handleRowKeyDown = (index: number, event: React.KeyboardEvent<HTMLDivElement>) => {
    // 只在行本身获得焦点时接管按键，避免抢走行内按钮的空格/回车
    if (event.target !== event.currentTarget) return;
    const acc = rows[index];
    if (!acc) return;

    switch (event.key) {
      case "ArrowDown":
        event.preventDefault();
        focusRow(index + 1);
        break;
      case "ArrowUp":
        event.preventDefault();
        focusRow(index - 1);
        break;
      case "Home":
        event.preventDefault();
        focusRow(0);
        break;
      case "End":
        event.preventDefault();
        focusRow(rows.length - 1);
        break;
      case " ":
        // 与复选框对齐：空格是「切换」，不是「只加选」
        event.preventDefault();
        if (event.shiftKey && lastClickedIndex.current !== null) {
          selectRange(lastClickedIndex.current, index);
        } else {
          toggleOne(acc.id);
          lastClickedIndex.current = index;
        }
        break;
      case "Enter":
        event.preventDefault();
        if (event.metaKey || event.ctrlKey) {
          void runForAccount(acc, () => refreshAccountQuota(acc.id));
        } else {
          onOpenDetail?.(acc);
        }
        break;
      default:
        break;
    }
  };

  const allVisibleSelected = rows.length > 0 && rows.every((r) => selectedIds.has(r.id));

  const toggleSelectAll = () => {
    if (allVisibleSelected) {
      const next = new Set(selectedIds);
      for (const r of rows) next.delete(r.id);
      onSelectedIdsChange(next);
    } else {
      const next = new Set(selectedIds);
      for (const r of rows) next.add(r.id);
      onSelectedIdsChange(next);
    }
  };

  const sortButton = (key: LedgerSortKey, label: string, className: string) => (
    <button
      type="button"
      onClick={() => onSortChange(key)}
      aria-label={`${getLedgerSortLabel(key)}`}
      className={`${className} inline-flex items-center gap-1 rounded px-1 py-0.5 text-left transition hover:text-zinc-800 dark:hover:text-zinc-200 ${
        sort === key ? "font-semibold text-zinc-800 dark:text-zinc-100" : ""
      }`}
    >
      {label}
      {sort === key && <span aria-hidden="true">↑</span>}
    </button>
  );

  return (
    <>
      <div className="overflow-hidden rounded-xl border border-zinc-200/70 bg-white dark:border-white/[0.07] dark:bg-white/[0.015]">
      <div
        role="grid"
        aria-label={t("ledger.ariaLabel")}
        aria-rowcount={rows.length}
        aria-colcount={9}
        className="max-h-full"
      >
        <div role="row" className="ledger-grid ledger-head font-medium">
          <span aria-hidden="true" />
          <span role="columnheader" aria-sort={sort === "name" ? "ascending" : "none"}>
            {sortButton("name", t("ledger.colAccount"), "")}
          </span>
          <span role="columnheader" className="ledger-col-tool">{t("ledger.colTool")}</span>
          <span role="columnheader" className="ledger-col-tier">{t("ledger.colTier")}</span>
          <span role="columnheader" className="text-right">{t("ledger.colRemaining")}</span>
          <span role="columnheader">{sortButton("quota-asc", t("ledger.colWater"), "")}</span>
          <span role="columnheader">{t("ledger.colStatus")}</span>
          <span role="columnheader" className="ledger-col-sync">
            {sortButton("recent", t("ledger.colSync"), "")}
          </span>
          <span aria-hidden="true" />
        </div>

        <div ref={virtual.listRef} role="rowgroup">
        {virtual.topSpacer > 0 && (
          <div aria-hidden="true" style={{ height: virtual.topSpacer }} />
        )}

        {rows.slice(virtual.start, virtual.end).map((account, offset) => {
          const index = virtual.start + offset;
          const quota = toQuotaView(account);
          const status = toStatusView(account, adapters);
          const claim = claimAvailability(account, adapters);
          const tone = waterTone(quota.pct);
          const selected = selectedIds.has(account.id);
          const busy = busyIds.has(account.id);
          const adapter = adapters.find((a) => a.id === account.toolId);
          const canQuery = adapter?.capabilities.supportsQuotaQuery === true;
          const canSwitch =
            adapter?.capabilities.supportsClientSwitch === true &&
            !account.isActiveOnClient &&
            account.status !== "disabled" &&
            account.hasLocalSnapshot !== false;
          const stale = isSnapshotStale(account.latestQuota?.fetchedAt);
          const syncLabel = account.latestQuota?.fetchedAt
            ? formatRelativeSyncTime(account.latestQuota.fetchedAt)
            : t("ledger.unqueried");

          return (
            <div
              key={account.id}
              id={`account-${account.id}`}
              role="row"
              ref={getRowRef(account.id)}
              tabIndex={
                index === activeIndex || (!activeRowVisible && index === virtual.start)
                  ? 0
                  : -1
              }
              data-selected={selected}
              data-active={index === activeIndex}
              data-row-index={index}
              aria-selected={selected}
              aria-rowindex={index + 2}
              onKeyDown={(e) => handleRowKeyDown(index, e)}
              onFocus={() => setActiveIndex(index)}
              onClick={() => setActiveIndex(index)}
              onDoubleClick={() => onOpenDetail?.(account)}
              className={`ledger-grid ledger-row cursor-default ${
                highlightedAccountId === account.id ? "account-focus-row" : ""
              }`}
            >
              <span role="gridcell" className="flex items-center">
                <button
                  type="button"
                  role="checkbox"
                  aria-checked={selected}
                  aria-label={t("ledger.selectAria", { label: accountDisplayLabel(account, t, adapters) })}
                  data-checked={selected}
                  onClick={(e) => handleSelectClick(index, e)}
                  className="ledger-check"
                >
                  <Check className="h-2.5 w-2.5" aria-hidden="true" strokeWidth={3} />
                </button>
              </span>

              <span role="gridcell" className="flex min-w-0 items-center gap-2">
                <ToolBrandIcon toolId={account.toolId} size="xs" decorative />
                <span className="min-w-0 flex-1">
                  <span className="flex min-w-0 items-center gap-1.5">
                    {status.mounted && (
                      <span
                        title={t("ledger.mountedTitle")}
                        aria-label={t("ledger.mountedAria")}
                        className="h-1.5 w-1.5 shrink-0 rounded-full bg-brand-500 shadow-[0_0_0_2.5px_rgba(16,185,129,0.16)]"
                      />
                    )}
                    <span className="truncate text-body font-semibold tracking-tight text-zinc-900 dark:text-zinc-100">
                      {accountDisplayLabel(account, t, adapters)}
                    </span>
                  </span>
                  <span className="mt-px block truncate font-mono text-label-xs text-zinc-500 dark:text-zinc-400">
                    {account.uidMasked}
                    {account.emailMasked ? ` · ${account.emailMasked}` : ""}
                  </span>
                </span>
              </span>

              <span role="gridcell" className="ledger-col-tool min-w-0 items-center gap-1.5">
                <span className="truncate text-xs text-zinc-600 dark:text-zinc-300">
                  {toolNameOf(account.toolId, adapters)}
                </span>
                {clientStatuses[account.toolId]?.isRunning && (
                  <span
                    className="h-1.5 w-1.5 shrink-0 rounded-full dot-success"
                    title={t("ledger.clientRunning")}
                    aria-hidden="true"
                  />
                )}
              </span>

              <span role="gridcell" className="ledger-col-tier items-center">
                {account.latestQuota?.planName ? (
                  <span className="truncate text-xs font-medium text-zinc-600 dark:text-zinc-300">
                    {localizeBackendError(account.latestQuota.planName)}
                  </span>
                ) : (
                  <span className="text-xs text-zinc-400 dark:text-zinc-600">—</span>
                )}
              </span>

              <span role="gridcell" className="truncate text-right">
                {quota.kind === "ratio" || quota.kind === "percent" ? (
                  <>
                    <span className="text-body font-semibold tabular-nums text-zinc-900 dark:text-zinc-100">
                      {quota.kind === "percent"
                        ? `${quota.pct}%`
                        : formatQuotaNumber(quota.remaining ?? 0)}
                    </span>
                    {quota.kind === "ratio" && (
                      <span className="ml-1 text-label-xs text-zinc-500 dark:text-zinc-400">
                        / {formatQuotaNumber(quota.total ?? 0)}{" "}
                        {localizedQuotaUnit(quota.unit, t)}
                      </span>
                    )}
                    {quota.extraBuckets > 0 && (
                      <span
                        title={t("ledger.extraBuckets", { count: quota.extraBuckets })}
                        className="ml-1 text-label-xs font-medium text-zinc-500 dark:text-zinc-400"
                      >
                        +{quota.extraBuckets}
                      </span>
                    )}
                  </>
                ) : quota.kind === "balance" ? (
                  <>
                    <span className="text-body font-semibold tabular-nums text-zinc-900 dark:text-zinc-100">
                      {formatQuotaNumber(quota.remaining ?? 0)}
                    </span>
                    <span className="ml-1 text-label-xs text-zinc-500 dark:text-zinc-400">
                      {localizedQuotaUnit(quota.unit, t)}
                    </span>
                  </>
                ) : quota.kind === "claim" ? (
                  <span className="text-xs text-zinc-500 dark:text-zinc-400">
                    {claim === "done" ? t("card.qoderClaimed") : t("ledger.claimBySign")}
                  </span>
                ) : (
                  <span className="text-xs text-zinc-400 dark:text-zinc-500">{t("ledger.unqueried")}</span>
                )}
              </span>

              <span role="gridcell" className="flex items-center gap-2">
                {quota.pct === null ? (
                  <span
                    className="text-xs text-zinc-400 dark:text-zinc-600"
                    title={quota.kind === "balance" ? t("drawer.noPercentBalance") : undefined}
                  >
                    —
                  </span>
                ) : (
                  <>
                    <span
                      role="progressbar"
                      aria-label={t("ledger.waterLevelAria", { label: accountDisplayLabel(account, t, adapters) })}
                      aria-valuenow={quota.pct}
                      aria-valuemin={0}
                      aria-valuemax={100}
                      className="ledger-meter"
                    >
                      <i data-tone={tone} style={{ width: `${quota.pct}%` }} />
                    </span>
                    <span
                      className={`w-8 shrink-0 text-right text-label-xs tabular-nums ${
                        tone === "critical"
                          ? "text-rose-600 dark:text-rose-400"
                          : tone === "low"
                            ? "text-amber-700 dark:text-amber-300"
                            : "text-zinc-500 dark:text-zinc-400"
                      }`}
                    >
                      {quota.pct}%
                    </span>
                  </>
                )}
              </span>

              <span role="gridcell" className={`flex items-center gap-1.5 text-xs ${TONE_TEXT[status.tone]}`}>
                <span className={`h-1.5 w-1.5 shrink-0 rounded-full ${TONE_DOT[status.tone]}`} aria-hidden="true" />
                <span className="truncate">{status.label}</span>
              </span>

              <span
                role="gridcell"
                className={`ledger-col-sync items-center text-label-xs tabular-nums ${
                  stale ? "text-amber-700 dark:text-amber-300" : "text-zinc-500 dark:text-zinc-400"
                }`}
                title={
                  account.latestQuota?.fetchedAt
                    ? t("ledger.syncTimeTitle")
                    : t("ledger.notQueriedTitle")
                }
              >
                <span className="truncate">{syncLabel}</span>
              </span>

              <span role="gridcell" className="ledger-actions">
                <button
                  type="button"
                  onClick={() => void runForAccount(account, () => refreshAccountQuota(account.id))}
                  disabled={busy || batchRunning || !canQuery}
                  aria-label={t("ledger.queryAria", { label: accountDisplayLabel(account, t, adapters) })}
                  title={canQuery ? t("ledger.refreshQuota") : t("ledger.queryUnsupported")}
                  className="ledger-act-secondary btn btn-icon btn-ghost h-6 w-6 shrink-0 !p-0 disabled:opacity-40"
                >
                  <RefreshCw className={`h-3 w-3 ${busy ? "animate-spin" : ""}`} aria-hidden="true" />
                </button>

                {(claim === "ready" || claim === "verify") && (
                  <button
                    type="button"
                    onClick={() => {
                      if (isManualClaimOnlyTool(account.toolId)) {
                        setManualClaimTarget(account);
                      } else {
                        void runForAccount(account, () => claimDailyBatch([account.id]));
                      }
                    }}
                    disabled={busy || batchRunning}
                    aria-label={t("ledger.claimAria", { label: accountDisplayLabel(account, t, adapters) })}
                    title={
                      claim === "verify"
                        ? t("ledger.claimVerifyTitle")
                        : t("ledger.claimTitle")
                    }
                    className="ledger-act-secondary btn btn-icon h-6 w-6 shrink-0 !p-0 text-brand-700 disabled:opacity-40 dark:text-brand-300"
                  >
                    <Sparkles className="h-3 w-3" aria-hidden="true" />
                  </button>
                )}

                {canSwitch && (
                  <button
                    type="button"
                    onClick={() => requestColdSwitch(account)}
                    disabled={busy || batchRunning}
                    aria-label={t("ledger.switchAria", { label: accountDisplayLabel(account, t, adapters) })}
                    title={t("ledger.switchTitle")}
                    className="ledger-act-secondary btn btn-icon btn-ghost h-6 w-6 shrink-0 !p-0 disabled:opacity-40"
                  >
                    <ArrowLeftRight className="h-3 w-3" aria-hidden="true" />
                  </button>
                )}

                <OverflowMenu
                  label={t("card.menuManage", { label: accountDisplayLabel(account, t, adapters) })}
                  items={[
                    ...(onOpenDetail
                      ? [
                          {
                            label: t("card.menuDetail"),
                            icon: PanelRightOpen,
                            onSelect: () => onOpenDetail(account),
                          },
                        ]
                      : []),
                    {
                      label: t("ledger.openClient"),
                      icon: MoreHorizontal,
                      onSelect: () => void launchToolClient(account.toolId),
                    },
                    {
                      label: account.status === "disabled" ? t("card.menuEnable") : t("card.menuDisable"),
                      icon: account.status === "disabled" ? PlayCircle : PauseCircle,
                      disabled: busy,
                      onSelect: () =>
                        void runForAccount(account, () => toggleAccountDisabled(account.id)),
                    },
                    {
                      label: t("card.menuDelete"),
                      icon: Trash2,
                      danger: true,
                      onSelect: () => setDeleteTarget(account),
                    },
                  ]}
                />
              </span>
            </div>
          );
        })}

        {virtual.bottomSpacer > 0 && (
          <div aria-hidden="true" style={{ height: virtual.bottomSpacer }} />
        )}
        </div>
      </div>

      {/* 全选行：放在表尾，避免表头左侧出现一个「全选」把列宽挤歪 */}
      <div className="flex items-center justify-between gap-3 border-t border-zinc-200/70 px-3.5 py-2 text-label-xs text-zinc-500 dark:border-white/[0.07] dark:text-zinc-400">
        <button
          type="button"
          onClick={toggleSelectAll}
          role="checkbox"
          aria-checked={allVisibleSelected}
          aria-label={t("ledger.selectAll", { count: rows.length })}
          className="inline-flex items-center gap-2 rounded px-1 py-0.5 transition hover:text-zinc-800 dark:hover:text-zinc-200"
        >
          <span data-checked={allVisibleSelected} className="ledger-check" aria-hidden="true">
            <Check className="h-2.5 w-2.5" strokeWidth={3} />
          </span>
          {t("ledger.selectAll", { count: rows.length })}
        </button>
        <span className="tabular-nums">
          {tn("ledger.totalCount", rows.length)}
          {hiddenSelectedCount > 0 && t("ledger.hiddenSelected", { count: hiddenSelectedCount })}
        </span>
      </div>
      </div>

      {selectedIds.size > 0 && (() => {
        const selectedList = accounts.filter((a) => selectedIds.has(a.id));
        const activeSelectedIds = selectedList
          .filter((a) => a.status !== "disabled")
          .map((a) => a.id);
        const disabledSelectedIds = selectedList
          .filter((a) => a.status === "disabled")
          .map((a) => a.id);

        return (
        // 批量操作栏是 fixed 定位，会横跨整个窗口，因此必须手动让开左侧栏宽度。
        // 此前硬编码 pl-[208px]（展开态侧栏宽度），侧栏折叠成 56px 后这条栏
        // 会整体偏右约 150px，视觉上不再居中。改为读 Dashboard 注入的
        // --sidebar-w 变量，随折叠状态自动跟随。
        <div className="pointer-events-none fixed inset-x-0 bottom-5 z-[45] flex justify-center pl-[var(--sidebar-w,208px)] transition-[padding] duration-[240ms] ease-[var(--ease-out-fast)]">
          <div
            role="status"
            aria-live="polite"
            className="pointer-events-auto flex animate-fade-up items-center gap-1.5 rounded-xl border border-zinc-200 bg-white px-3 py-1.5 shadow-float dark:border-white/[0.1] dark:bg-zinc-900"
          >
            <span className="mr-1 text-xs text-zinc-600 dark:text-zinc-300">
              {t("ledger.selectedCount")}{" "}
              <b className="font-semibold text-zinc-900 dark:text-zinc-50">{selectedIds.size}</b>
              {t("ledger.selectedUnit") ? ` ${t("ledger.selectedUnit")}` : ""}
            </span>
            <button
              type="button"
              onClick={() => {
                if (batchRunning) return;
                setBatchRefreshing(true);
                void (async () => {
                  try {
                    await refreshAccountQuotas([...selectedIds]);
                  } finally {
                    setBatchRefreshing(false);
                  }
                })();
              }}
              disabled={batchRunning}
              className="btn btn-sm btn-ghost gap-1"
            >
              {batchRefreshing ? (
                <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
              ) : (
                <RefreshCw className="h-3 w-3" aria-hidden="true" />
              )}
              {batchRefreshing ? t("ledger.batchRefreshing") : t("card.query")}
            </button>
            <button
              type="button"
              onClick={() => void claimDailyBatch([...selectedIds])}
              disabled={batchRunning}
              className="btn btn-sm btn-brand-soft gap-1"
            >
              <Sparkles className="h-3 w-3" aria-hidden="true" />
              {t("card.claim")}
            </button>
            {activeSelectedIds.length > 0 && (
              <button
                type="button"
                onClick={() => {
                  if (bulkBusy) return;
                  setBulkBusy(true);
                  void (async () => {
                    try {
                      await toggleAccountsDisabled(activeSelectedIds, true);
                    } finally {
                      setBulkBusy(false);
                    }
                  })();
                }}
                disabled={batchRunning || bulkBusy}
                className="btn btn-sm btn-ghost gap-1"
              >
                <PauseCircle className="h-3 w-3" aria-hidden="true" />
                {t("ledger.disable")}
              </button>
            )}
            {disabledSelectedIds.length > 0 && (
              <button
                type="button"
                onClick={() => {
                  if (bulkBusy) return;
                  setBulkBusy(true);
                  void (async () => {
                    try {
                      await toggleAccountsDisabled(disabledSelectedIds, false);
                    } finally {
                      setBulkBusy(false);
                    }
                  })();
                }}
                disabled={batchRunning || bulkBusy}
                className="btn btn-sm btn-ghost gap-1"
              >
                <PlayCircle className="h-3 w-3" aria-hidden="true" />
                {t("ledger.enable")}
              </button>
            )}
            <button
              type="button"
              onClick={() => onSelectedIdsChange(new Set())}
              className="ml-1 rounded px-1.5 text-xs text-zinc-500 transition hover:text-zinc-800 dark:hover:text-zinc-200"
            >
              {t("common.cancel")}
            </button>
          </div>
        </div>
        );
      })()}

      <ConfirmDialog
        open={Boolean(deleteTarget)}
        title={t("ledger.deleteTitle")}
        description={
          deleteTarget
            ? t("ledger.deleteDesc", { label: deleteTarget.label, uid: deleteTarget.uidMasked })
            : ""
        }
        confirmLabel={t("common.delete")}
        danger
        onCancel={() => setDeleteTarget(null)}
        onConfirm={() => {
          const target = deleteTarget;
          setDeleteTarget(null);
          if (target) void deleteAccount(target.id);
        }}
      />

      <DoubaoManualClaimModal
        account={manualClaimTarget}
        onClose={() => setManualClaimTarget(null)}
      />
    </>
  );
}
