import { Fragment, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  AlertTriangle,
  ArrowRight,
  Globe,
  HardDriveDownload,
  Loader2,
  Play,
  Plus,
  Search,
  Upload,
} from "lucide-react";
import { AccountCard } from "../../components/AccountCard";
import { AccountLedger } from "../../components/ledger/AccountLedger";
import { ConfirmDialog } from "../../components/ui/ConfirmDialog";
import { ToolBrandIcon } from "../../components/ToolBrandIcon";
import { UpdateBanner } from "../../components/UpdateBanner";
import { useVirtualList } from "../../components/ui/useVirtualList";
import type { LedgerSortKey } from "../../components/ledger/ledgerModel";
import { useToastActions } from "../../context/QwitchContext";
import { resolveRunningState } from "../../domain/clientStatus";
import type { ToolBrandMeta, VisibleToolEntry } from "../../domain/toolRegistry";
import { useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import type {
  AccountSummary,
  AuthMethod,
  ClientHostStatus,
  ToolId,
} from "../../types/qwitch";
import type { AccountGroup, AllViewMode, NavSection } from "./types";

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

const ACCOUNT_CARD_MIN_WIDTH = 300;
const ACCOUNT_GRID_VIRTUALIZE_THRESHOLD = 12;
const ACCOUNT_CARD_ESTIMATE_HEIGHT = 190;

/**
 * 账号卡片网格：小列表保持 CSS auto-fill 网格；超过阈值后按行虚拟化，
 * 只渲染视口附近的行，避免大账号库一次性挂载全部 AccountCard。
 *
 * 虚拟化时所有卡片仍是同一个 grid 容器的直接子元素（按 account.id 作 key），
 * 列数随窗口宽度变化时卡片只改变网格位置、不会因父行 key 变化被卸载，
 * 从而保留卡片内的弹窗/重命名草稿等交互状态。
 */
function VirtualAccountGrid({
  accounts,
  gapPx,
  focusAccountId,
  onOpenBindModal,
  onOpenDetail,
  trailing,
}: {
  accounts: AccountSummary[];
  gapPx: number;
  focusAccountId: string | null;
  onOpenBindModal: (account: AccountSummary, preferredMethod?: AuthMethod) => void;
  onOpenDetail: (account: AccountSummary) => void;
  trailing?: ReactNode;
}) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [width, setWidth] = useState(0);
  const columns =
    width > 0
      ? Math.max(1, Math.floor((width + gapPx) / (ACCOUNT_CARD_MIN_WIDTH + gapPx)))
      : 1;
  const rowCount = Math.ceil(accounts.length / columns);
  const shouldVirtualize = rowCount > ACCOUNT_GRID_VIRTUALIZE_THRESHOLD;

  // 首帧前同步量一次宽度，避免大账号库先按单列渲染一帧再跳到多列。
  // 隐藏态（clientWidth === 0）跳过更新，防止切回页签时列数塌陷导致滚动恢复错位。
  useLayoutEffect(() => {
    const el = containerRef.current;
    if (el && el.clientWidth > 0) setWidth(el.clientWidth);
  }, [shouldVirtualize]);

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    const update = () => {
      if (el.clientWidth > 0) setWidth(el.clientWidth);
    };
    update();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(update);
    ro.observe(el);
    return () => ro.disconnect();
  }, [shouldVirtualize]);

  const accountsRef = useRef(accounts);
  accountsRef.current = accounts;
  const columnsRef = useRef(columns);
  columnsRef.current = columns;

  const cardHeightsRef = useRef(new Map<string, number>());
  const cardElementsRef = useRef(new Map<string, HTMLElement>());
  const cardKeyByElementRef = useRef(new WeakMap<Element, string>());
  const cardObserverRef = useRef<ResizeObserver | null>(null);
  const cardBumpScheduledRef = useRef(false);
  const cardRefCallbacksRef = useRef(new Map<string, (el: HTMLDivElement | null) => void>());
  const activeHandlersRef = useRef(new Map<string, (active: boolean) => void>());
  const [cardHeightVersion, setCardHeightVersion] = useState(0);
  const [activeIds, setActiveIds] = useState<Set<string>>(() => new Set());
  const virtualFirstVisibleRef = useRef(0);

  const rowHeightFor = useCallback((rowIndex: number, heights: Map<string, number>) => {
    let max: number | null = null;
    const cols = columnsRef.current;
    const list = accountsRef.current;
    for (let c = 0; c < cols; c += 1) {
      const acc = list[rowIndex * cols + c];
      if (!acc) continue;
      const measured = heights.get(acc.id);
      if (measured !== undefined && (max === null || measured > max)) max = measured;
    }
    return max ?? ACCOUNT_CARD_ESTIMATE_HEIGHT;
  }, []);

  const rowHeights = useMemo(() => {
    void cardHeightVersion;
    const heights = new Array<number>(rowCount);
    for (let r = 0; r < rowCount; r += 1) {
      let max: number | null = null;
      for (let c = 0; c < columns; c += 1) {
        const acc = accounts[r * columns + c];
        if (!acc) continue;
        const measured = cardHeightsRef.current.get(acc.id);
        if (measured !== undefined && (max === null || measured > max)) max = measured;
      }
      heights[r] = max ?? ACCOUNT_CARD_ESTIMATE_HEIGHT;
    }
    return heights;
  }, [accounts, columns, rowCount, cardHeightVersion]);

  const rowKeys = useMemo(
    () => Array.from({ length: rowCount }, (_, index) => `row:${index}`),
    [rowCount]
  );
  const virtual = useVirtualList({
    keys: rowKeys,
    estimateHeight: ACCOUNT_CARD_ESTIMATE_HEIGHT,
    rowHeights,
    overscan: 2,
    threshold: ACCOUNT_GRID_VIRTUALIZE_THRESHOLD,
  });
  virtualFirstVisibleRef.current = virtual.firstVisible;
  const adjustScroll = virtual.adjustScroll;
  const scrollToIndex = virtual.scrollToIndex;

  useEffect(() => {
    return () => {
      cardObserverRef.current?.disconnect();
      cardObserverRef.current = null;
    };
  }, []);

  const updateCardHeight = useCallback(
    (accountId: string, height: number) => {
      if (!Number.isFinite(height) || height <= 0) return;
      const prev = cardHeightsRef.current.get(accountId);
      if (prev !== undefined && Math.abs(prev - height) < 0.5) return;
      const index = accountsRef.current.findIndex((acc) => acc.id === accountId);
      if (index < 0) return;
      const rowIndex = Math.floor(index / columnsRef.current);
      const oldRowHeight = rowHeightFor(rowIndex, cardHeightsRef.current);
      cardHeightsRef.current.set(accountId, height);
      const newRowHeight = rowHeightFor(rowIndex, cardHeightsRef.current);
      if (rowIndex < virtualFirstVisibleRef.current && newRowHeight !== oldRowHeight) {
        adjustScroll(newRowHeight - oldRowHeight);
      }
      if (cardBumpScheduledRef.current) return;
      cardBumpScheduledRef.current = true;
      const bump = () => {
        cardBumpScheduledRef.current = false;
        setCardHeightVersion((v) => v + 1);
      };
      if (typeof requestAnimationFrame === "function") requestAnimationFrame(bump);
      else setTimeout(bump, 0);
    },
    [adjustScroll, rowHeightFor]
  );

  const getCardRef = useCallback(
    (accountId: string) => {
      const cache = cardRefCallbacksRef.current;
      const cached = cache.get(accountId);
      if (cached) return cached;
      const callback = (el: HTMLDivElement | null) => {
        const prev = cardElementsRef.current.get(accountId);
        if (prev && prev !== el) {
          cardObserverRef.current?.unobserve(prev);
          cardKeyByElementRef.current.delete(prev);
          cardElementsRef.current.delete(accountId);
        }
        if (!el) return;
        cardElementsRef.current.set(accountId, el);
        cardKeyByElementRef.current.set(el, accountId);
        if (!cardObserverRef.current && typeof ResizeObserver !== "undefined") {
          cardObserverRef.current = new ResizeObserver((entries) => {
            for (const entry of entries) {
              const id = cardKeyByElementRef.current.get(entry.target);
              if (!id) continue;
              const target = entry.target as HTMLElement;
              const borderBox = entry.borderBoxSize?.[0];
              const height = borderBox
                ? borderBox.blockSize
                : target.getBoundingClientRect().height;
              updateCardHeight(id, height);
            }
          });
        }
        cardObserverRef.current?.observe(el);
        const height = el.getBoundingClientRect().height;
        if (height > 0) updateCardHeight(accountId, height);
      };
      cache.set(accountId, callback);
      return callback;
    },
    [updateCardHeight]
  );

  const getActiveChangeHandler = useCallback((accountId: string) => {
    const cache = activeHandlersRef.current;
    const cached = cache.get(accountId);
    if (cached) return cached;
    const handler = (active: boolean) => {
      setActiveIds((prev) => {
        const has = prev.has(accountId);
        if (active === has) return prev;
        const next = new Set(prev);
        if (active) next.add(accountId);
        else next.delete(accountId);
        return next;
      });
    };
    cache.set(accountId, handler);
    return handler;
  }, []);

  // 手动领取跳转：目标卡片可能不在当前虚拟窗口内，先滚动到它所在的行。
  useEffect(() => {
    if (!focusAccountId) return;
    const index = accounts.findIndex((acc) => acc.id === focusAccountId);
    if (index < 0) return;
    scrollToIndex(Math.floor(index / columns), "center");
  }, [focusAccountId, accounts, columns, scrollToIndex]);

  // 有进行中交互（弹窗/重命名/请求中）的卡片即使滚出虚拟窗口也保留挂载，
  // 避免滚动或重新分行时把弹窗与未保存输入一起卸载掉。
  const pinnedRows = useMemo(() => {
    if (activeIds.size === 0) return [] as number[];
    const rows = new Set<number>();
    for (const id of activeIds) {
      const index = accounts.findIndex((acc) => acc.id === id);
      if (index >= 0) rows.add(Math.floor(index / columns));
    }
    return [...rows].sort((a, b) => a - b);
  }, [activeIds, accounts, columns]);

  const renderedRows = useMemo(() => {
    if (!virtual.virtualized) {
      return Array.from({ length: rowCount }, (_, index) => index);
    }
    const rows = new Set<number>();
    for (let row = virtual.start; row < virtual.end; row += 1) rows.add(row);
    for (const row of pinnedRows) rows.add(row);
    return [...rows].sort((a, b) => a - b);
  }, [virtual.virtualized, virtual.start, virtual.end, pinnedRows, rowCount]);

  const firstRow = renderedRows[0] ?? 0;
  const lastRow = renderedRows[renderedRows.length - 1] ?? -1;
  const topSpacer = virtual.virtualized ? (virtual.offsets[firstRow] ?? 0) : 0;
  const bottomSpacer = virtual.virtualized
    ? (virtual.offsets[rowCount] ?? 0) - (virtual.offsets[lastRow + 1] ?? 0)
    : 0;

  const gridChildren: ReactNode[] = [];
  if (topSpacer > 0) {
    gridChildren.push(
      <div
        key="spacer-top"
        aria-hidden="true"
        style={{ gridColumn: "1 / -1", height: topSpacer }}
      />
    );
  }
  renderedRows.forEach((rowIndex, position) => {
    if (position > 0 && virtual.virtualized) {
      const previousRow = renderedRows[position - 1];
      const gap =
        (virtual.offsets[rowIndex] ?? 0) - (virtual.offsets[previousRow + 1] ?? 0);
      if (gap > 0) {
        gridChildren.push(
          <div
            key={`spacer-${rowIndex}`}
            aria-hidden="true"
            style={{ gridColumn: "1 / -1", height: gap }}
          />
        );
      }
    }
    const rowAccounts = accounts.slice(rowIndex * columns, (rowIndex + 1) * columns);
    rowAccounts.forEach((acc) => {
      gridChildren.push(
        <div
          key={acc.id}
          ref={getCardRef(acc.id)}
          className={gapPx === 12 ? "pb-3" : "pb-3.5"}
        >
          <AccountCard
            account={acc}
            highlighted={focusAccountId === acc.id}
            onOpenBindModal={onOpenBindModal}
            onOpenDetail={onOpenDetail}
            onActiveChange={getActiveChangeHandler(acc.id)}
          />
        </div>
      );
    });
  });
  if (bottomSpacer > 0) {
    gridChildren.push(
      <div
        key="spacer-bottom"
        aria-hidden="true"
        style={{ gridColumn: "1 / -1", height: bottomSpacer }}
      />
    );
  }
  if (trailing) gridChildren.push(<Fragment key="trailing">{trailing}</Fragment>);

  return (
    <div ref={containerRef}>
      <div
        ref={virtual.listRef}
        className="grid"
        style={{
          gridTemplateColumns: `repeat(${columns}, minmax(0, 1fr))`,
          columnGap: gapPx,
          rowGap: 0,
        }}
      >
        {gridChildren}
      </div>
    </div>
  );
}

export interface AccountsListViewProps {
  isInitializing: boolean;
  /** 全量账号数（不受作用域/搜索裁剪），用于区分「空库」与「作用域为空」 */
  totalAccountCount: number;
  migrationFrozen: boolean;
  onMigrationFrozenChange: (frozen: boolean) => void;
  updateBannerDismissed: boolean;
  onDismissUpdateBanner: () => void;
  onOpenSettings: () => void;

  activeToolFilter?: ToolId;
  activeToolMeta?: ToolBrandMeta;
  scopeAccounts: AccountSummary[];
  clientStatuses: Record<string, ClientHostStatus>;
  visibleTools: VisibleToolEntry[];
  launchingToolId: string | null;
  onLaunchToolClient: (toolId: ToolId) => void;
  onImport: (method?: AuthMethod, toolId?: ToolId) => void;
  onOpenRestoreBackup: () => void;

  nav: NavSection;
  viewMode: AllViewMode;
  onClearFilters: () => void;

  filteredAccounts: AccountSummary[];
  sortedFlatAccounts: AccountSummary[];
  groupedModules: AccountGroup[];
  ledgerSort: LedgerSortKey;
  onLedgerSortChange: (sort: LedgerSortKey) => void;
  focusAccountId: string | null;
  selectedAccountIds: Set<string>;
  onSelectedIdsChange: (ids: Set<string>) => void;
  onOpenDetail: (account: AccountSummary) => void;
  onOpenBindModal: (account: AccountSummary, preferredMethod?: AuthMethod) => void;
  isFiltered: boolean;
}

/**
 * 账号分区的内容区：冻结提示 / 更新横幅 / 模块条 / 三套列表排布（台账 · 分组 · 平铺）。
 *
 * 只负责渲染与轻交互；所有会写全局状态的动作都以语义回调上抛，
 * 便于父层继续持有唯一的状态源。
 */
export function AccountsListView({
  isInitializing,
  totalAccountCount,
  migrationFrozen,
  onMigrationFrozenChange,
  updateBannerDismissed,
  onDismissUpdateBanner,
  onOpenSettings,
  activeToolFilter,
  activeToolMeta,
  scopeAccounts,
  clientStatuses,
  visibleTools,
  launchingToolId,
  onLaunchToolClient,
  onImport,
  onOpenRestoreBackup,
  nav,
  viewMode,
  onClearFilters,
  filteredAccounts,
  sortedFlatAccounts,
  groupedModules,
  ledgerSort,
  onLedgerSortChange,
  focusAccountId,
  selectedAccountIds,
  onSelectedIdsChange,
  onOpenDetail,
  onOpenBindModal,
  isFiltered,
}: AccountsListViewProps) {
  const { t, tn } = useI18n();
  const { showToast } = useToastActions();
  const [confirmResumeFreezeOpen, setConfirmResumeFreezeOpen] = useState(false);

  const handleConfirmResumeFreeze = () => {
    void (async () => {
      try {
        await invoke("resume_after_migration_freeze");
        onMigrationFrozenChange(false);
        setConfirmResumeFreezeOpen(false);
        showToast(t("backup.resumedToast"), "success");
      } catch (err) {
        showToast(
          localizeBackendError(err instanceof Error ? err.message : String(err)),
          "error"
        );
      }
    })();
  };

  return (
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
        onConfirm={handleConfirmResumeFreeze}
      />

      <UpdateBanner
        onOpenSettings={onOpenSettings}
        dismissed={updateBannerDismissed}
        onDismiss={onDismissUpdateBanner}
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
              onClick={() => void onLaunchToolClient(activeToolFilter)}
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
              onClick={() => onImport(undefined, activeToolFilter)}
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
            onClick={() => onImport("local_import")}
            className="btn btn-md btn-primary gap-1.5"
          >
            <HardDriveDownload className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            {t("dashboard.emptyLocalImport")}
          </button>
          <button
            type="button"
            onClick={() => onImport("webview_oauth")}
            className="btn btn-md btn-secondary gap-1.5"
          >
            <Globe className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            {t("dashboard.emptyWebviewOAuth")}
          </button>
        </div>
        {!activeToolFilter && totalAccountCount === 0 && (
          <button
            type="button"
            onClick={onOpenRestoreBackup}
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
          onClick={onClearFilters}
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
        onSortChange={onLedgerSortChange}
        selectedIds={selectedAccountIds}
        onSelectedIdsChange={onSelectedIdsChange}
        hiddenSelectedCount={(() => {
          const visibleIds = new Set(filteredAccounts.map((a) => a.id));
          let hidden = 0;
          for (const id of selectedAccountIds) {
            if (!visibleIds.has(id)) hidden += 1;
          }
          return hidden;
        })()}
        onOpenDetail={onOpenDetail}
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
                  onClick={() => void onLaunchToolClient(group.id)}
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
                  onClick={() => onImport(undefined, group.id)}
                  className="btn btn-xs btn-ghost shrink-0 gap-1 whitespace-nowrap"
                >
                  <Plus className="h-3 w-3 shrink-0" aria-hidden="true" />
                  {t("dashboard.addAccountBtn")}
                </button>
              </div>
            </div>

            <VirtualAccountGrid
              accounts={group.accounts}
              gapPx={12}
              focusAccountId={focusAccountId}
              onOpenBindModal={onOpenBindModal}
              onOpenDetail={onOpenDetail}
              trailing={
                group.accounts.length === 1 && !isFiltered ? (
                  <SecondAccountGhostCard
                    toolName={group.name}
                    scopeHint={t("dashboard.addSecondAccountHint")}
                    onClick={() => onImport(undefined, group.id)}
                  />
                ) : undefined
              }
            />
          </section>
        ))}
      </div>
    ) : (
      <VirtualAccountGrid
        accounts={sortedFlatAccounts}
        gapPx={14}
        focusAccountId={focusAccountId}
        onOpenBindModal={onOpenBindModal}
        onOpenDetail={onOpenDetail}
        trailing={
          activeToolFilter &&
          activeToolMeta &&
          sortedFlatAccounts.length === 1 &&
          !isFiltered ? (
            <SecondAccountGhostCard
              toolName={activeToolMeta.name}
              scopeHint={t("dashboard.addSecondAccountHint")}
              onClick={() => onImport(undefined, activeToolFilter)}
            />
          ) : undefined
        }
      />
    )}
    </div>
  );
}
