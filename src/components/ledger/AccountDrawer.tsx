import React, { useEffect, useMemo, useRef } from "react";
import { createPortal } from "react-dom";
import {
  AlertCircle,
  ArrowLeftRight,
  Check,
  ClipboardPaste,
  Cpu,
  Globe,
  KeyRound,
  Loader2,
  PauseCircle,
  Pencil,
  PlayCircle,
  RefreshCw,
  RotateCcw,
  Sparkles,
  Trash2,
  X,
} from "lucide-react";
import type { AccountSummary, AuthMethod } from "../../types/qwitch";
import { useFeedback, useLogs, useQwitch } from "../../context/QwitchContext";
import { ToolBrandIcon } from "../ToolBrandIcon";
import { OverflowMenu } from "../ui/OverflowMenu";
import { ConfirmDialog } from "../ui/ConfirmDialog";
import { DoubaoManualClaimModal } from "../DoubaoManualClaimModal";
import { isManualClaimOnlyTool } from "../../domain/selectors";
import { usePresence } from "../ui/usePresence";
import { formatRelativeSyncTime, isSnapshotStale } from "../../domain/time";
import { getToolBrandMeta } from "../../domain/toolRegistry";
import { accountDisplayLabel } from "../../domain/accountLabel";
import { formatDateTime, formatTime, t, useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import { localizedQuotaUnit } from "../../domain/quotaText";
import { formatLogMessage } from "../../domain/logText";
import type { MessageKey } from "../../i18n";
import {
  LEDGER_TONE_DOT,
  LEDGER_TONE_TEXT,
  claimAvailability,
  formatQuotaNumber,
  toStatusView,
  waterTone,
  type LedgerQuotaView,
} from "./ledgerModel";

const RENEWAL_LABEL: Record<string, MessageKey> = {
  auto_refresh: "drawer.renewal.autoRefresh",
  cookie_keepalive: "drawer.renewal.cookieKeepalive",
  client_sync: "drawer.renewal.clientSync",
  manual: "drawer.renewal.manual",
};

const ACTION_LABEL: Record<string, MessageKey> = {
  import: "drawer.action.import",
  query: "drawer.action.query",
  claim: "drawer.action.claim",
  switch: "drawer.action.switch",
  keepalive: "drawer.action.keepalive",
};

/** 分钟数 → 人话：45 → 45 分钟，300 → 5 小时，4320 → 3 天 */
function humanizeMinutes(min: number): string {
  if (min < 60) return t("drawer.minutes", { count: min });
  if (min < 60 * 24) return t("drawer.hours", { count: Math.round(min / 60) });
  return t("drawer.days", { count: Math.round(min / (60 * 24)) });
}

const TONE_TEXT = LEDGER_TONE_TEXT;
const TONE_DOT = LEDGER_TONE_DOT;

/** 单个额度桶一行：有可信总量才画条，纯余额只报数 */
function BucketRow({ quota }: { quota: LedgerQuotaView }) {
  const { t } = useI18n();
  const tone = waterTone(quota.pct);
  return (
    <div className="py-2 first:pt-0 last:pb-0">
      <div className="flex items-baseline justify-between gap-2">
        <span className="truncate text-label-xs text-zinc-600 dark:text-zinc-300">
          {localizeBackendError(quota.bucketLabel)}
        </span>
        <span className="shrink-0 whitespace-nowrap text-label-sm font-semibold tabular-nums text-zinc-900 dark:text-zinc-100">
          {formatQuotaNumber(quota.remaining ?? 0)}
          {quota.total !== null && quota.kind === "ratio" && (
            <span className="font-normal text-zinc-500 dark:text-zinc-400">
              {" / "}
              {formatQuotaNumber(quota.total)} {localizedQuotaUnit(quota.unit, t)}
            </span>
          )}
          {quota.kind === "percent" && (
            <span className="font-normal text-zinc-500 dark:text-zinc-400">%</span>
          )}
          {quota.kind === "balance" && (
            <span className="ml-1 font-normal text-zinc-500 dark:text-zinc-400">
              {localizedQuotaUnit(quota.unit, t)}
            </span>
          )}
        </span>
      </div>
      {quota.pct !== null ? (
        <div className="mt-1.5 flex items-center gap-2">
          <span className="ledger-meter">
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
        </div>
      ) : (
        <p className="mt-1 text-label-xs text-zinc-400 dark:text-zinc-500">
          {quota.kind === "balance"
            ? t("drawer.noPercentBalance")
            : quota.kind === "claim"
              ? t("drawer.noPercentClaim")
              : t("drawer.notQueriedShort")}
        </p>
      )}
    </div>
  );
}

function CapabilityChip({
  enabled,
  icon: Icon,
  label,
}: {
  enabled: boolean;
  icon: React.ComponentType<{ className?: string }>;
  label: string;
}) {
  const { t } = useI18n();
  return (
    <span
      className={`inline-flex items-center gap-1 text-xs ${
        enabled
          ? "font-medium text-zinc-700 dark:text-zinc-200"
          : "text-zinc-400 line-through dark:text-zinc-600"
      }`}
      title={t(
        enabled ? "drawer.capabilityAvailable" : "drawer.capabilityUnsupported",
        { label }
      )}
    >
      <Icon
        className={`h-3 w-3 ${enabled ? "text-emerald-600 dark:text-emerald-400" : ""}`}
        aria-hidden="true"
      />
      {label}
    </span>
  );
}

/**
 * 账号详情抽屉（右侧 Overlay，不挤压表格列宽）。
 *
 * 设计约束：
 * - 只接收 id，账号数据从当前列表实时查，避免「查额后抽屉还是旧数字」
 * - Esc 关闭并把焦点还给触发它的行
 * - 不设背景遮罩：它是一个「检视面板」，开着的时候仍要能看着表格继续扫
 */
interface AccountDrawerProps {
  account: AccountSummary | null;
  onClose: () => void;
  onOpenBindModal?: (account: AccountSummary, preferredMethod?: AuthMethod) => void;
  /** 关闭后要还焦点的元素（通常是触发行） */
  returnFocusTo?: HTMLElement | null;
}

export function AccountDrawer(props: AccountDrawerProps) {
  const { account: accountProp } = props;
  const open = Boolean(accountProp);
  const { mounted, state } = usePresence(open, 160);
  const [cachedAccount, setCachedAccount] = React.useState<AccountSummary | null>(accountProp);

  useEffect(() => {
    if (accountProp) {
      setCachedAccount(accountProp);
    }
  }, [accountProp]);

  useEffect(() => {
    if (!mounted && !accountProp) {
      setCachedAccount(null);
    }
  }, [mounted, accountProp]);

  const account = accountProp ?? cachedAccount;
  if (!mounted || !account) return null;

  return (
    <AccountDrawerPanel
      {...props}
      account={account}
      open={open}
      isClosing={state === "closed"}
    />
  );
}

function AccountDrawerPanel({
  account,
  open,
  isClosing,
  onClose,
  onOpenBindModal,
  returnFocusTo,
}: AccountDrawerProps & {
  account: AccountSummary;
  open: boolean;
  isClosing: boolean;
}) {
  const {
    adapters,
    refreshAccountQuota,
    claimDailyBatch,
    requestColdSwitch,
    toggleAccountDisabled,
    deleteAccount,
    launchToolClient,
    renameAccount,
    recoverAccount,
  } = useQwitch();
  const { logs } = useLogs();
  const { batchProgress } = useFeedback();

  const { t, resolvedLocale } = useI18n();
  const [refreshing, setRefreshing] = React.useState(false);
  const [recovering, setRecovering] = React.useState(false);
  const [editingLabel, setEditingLabel] = React.useState(false);
  const [labelDraft, setLabelDraft] = React.useState("");
  const [renaming, setRenaming] = React.useState(false);
  // 渲染期不能调 Date.now()（不纯，会在每次重渲染时产生不同结果）
  const [nowMs, setNowMs] = React.useState<number | null>(null);
  const [confirmDelete, setConfirmDelete] = React.useState(false);
  const [manualClaimOpen, setManualClaimOpen] = React.useState(false);
  const panelRef = useRef<HTMLElement | null>(null);

  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      // 上层还有命令面板或确认弹窗时，Esc 只应关闭上层弹窗，不应顺带把抽屉也关掉
      if (
        document.querySelector(
          '[data-command-palette="true"], [role="alertdialog"], [role="dialog"][aria-modal="true"]'
        )
      ) {
        return;
      }
      e.stopPropagation();
      onCloseRef.current();
    };
    document.addEventListener("keydown", onKey);
    // 焦点落在面板本身（tabIndex=-1）而不是关闭按钮：
    // 屏幕阅读器会播报面板标题，同时不会给鼠标用户画一个突兀的焦点环。
    panelRef.current?.focus({ preventScroll: true });
    return () => document.removeEventListener("keydown", onKey);
  }, [open]);

  /**
   * 点抽屉外部即关闭。
   *
   * 心智模型是「点非详情区 = 用户要去干别的事」，工具栏、空白画布等一律
   * 立即关闭。上层还有命令面板/确认框/模态弹窗时跳过——它们 portal 到
   * body，点它们属于操作弹窗本身；这条与上面 Esc 的判断同源，避免
   * 「确认框还开着、底层抽屉却没了」。
   *
   * 账号卡片/台账行是例外：它们是「双击开详情」的入口，双击应原地切换
   * 内容而非关了再开。浏览器在第一次 mousedown 时无法区分单击/双击，
   * 所以落在这些元素上时延迟关闭，等 dblclick 到达就取消——单击仍会
   * 关闭，双击则直接把详情切到新账号（沿用原有 handleOpenAccountDetail）。
   *
   * 用 mousedown 而非 click，与 OverflowMenu/ToolScopeDropdown 的
   * 「点外部关闭」保持一致，也避免拖拽空白处松开时误关。
   */
  useEffect(() => {
    if (!open) return;
    const OVERLAY_SELECTOR =
      '[data-command-palette="true"], [role="alertdialog"], [role="dialog"][aria-modal="true"]';
    // 略大于系统双击阈值，给 dblclick 留出到达窗口
    const DBLCLICK_GRACE_MS = 260;
    const DETAIL_ENTRY_SELECTOR = '[data-account-card], [role="row"][data-row-index]';
    let closeTimer: number | null = null;

    const cancelPendingClose = () => {
      if (closeTimer !== null) {
        window.clearTimeout(closeTimer);
        closeTimer = null;
      }
    };
    const hasOverlay = () => Boolean(document.querySelector(OVERLAY_SELECTOR));

    const onOutsideDown = (e: MouseEvent) => {
      const target = e.target as Node | null;
      if (!target) return;
      if (panelRef.current?.contains(target)) {
        // 点回面板内部说明用户没有离开详情区：取消卡片单击留下的延迟关闭定时器。
        cancelPendingClose();
        return;
      }
      if (hasOverlay()) return;

      cancelPendingClose();
      const element = target instanceof Element ? target : null;
      if (element?.closest(DETAIL_ENTRY_SELECTOR)) {
        closeTimer = window.setTimeout(() => {
          closeTimer = null;
          if (!hasOverlay()) onCloseRef.current();
        }, DBLCLICK_GRACE_MS);
        return;
      }
      onCloseRef.current();
    };

    // 捕获阶段先于卡片自身的 onDoubleClick，确保取消关闭不依赖事件顺序
    const onDoubleClick = (e: MouseEvent) => {
      const target = e.target;
      if (target instanceof Element && target.closest(DETAIL_ENTRY_SELECTOR)) {
        cancelPendingClose();
      }
    };

    document.addEventListener("mousedown", onOutsideDown);
    document.addEventListener("dblclick", onDoubleClick, true);
    return () => {
      cancelPendingClose();
      document.removeEventListener("mousedown", onOutsideDown);
      document.removeEventListener("dblclick", onDoubleClick, true);
    };
  }, [open]);

  useEffect(() => {
    if (open) return;
    returnFocusTo?.focus?.();
  }, [open, returnFocusTo]);

  // 时间基准放在 effect 里取，渲染期保持纯函数（eslint react-hooks 要求）
  useEffect(() => {
    if (!open) {
      setNowMs(null);
      setEditingLabel(false);
      return;
    }
    setNowMs(Date.now());
    setEditingLabel(false);
    setLabelDraft(account?.label ?? "");
  }, [open, account?.id, account?.label]);

  const recentLogs = useMemo(() => {
    return logs.filter((l) => l.accountId === account.id).slice(0, 5);
  }, [logs, account]);

  const adapter = adapters.find((a) => a.id === account.toolId);
  const caps = adapter?.capabilities;

  const status = toStatusView(account, adapters);
  const claim = claimAvailability(account, adapters);
  const toolMeta = getToolBrandMeta(account.toolId, adapters);
  const buckets = account.latestQuota?.buckets ?? [];
  const stale = isSnapshotStale(account.latestQuota?.fetchedAt);
  const busy = Boolean(batchProgress?.running);
  const needsRecovery = account.status === "expired" || account.status === "risk_paused";
  const missingApiToken = account.hasApiToken === false;

  const handleSaveRename = async () => {
    if (renaming) return;
    const trimmed = labelDraft.trim();
    const hasCustomAlias = Boolean(account.accountName && account.accountName !== account.label);
    if ((!trimmed && hasCustomAlias) || (trimmed && trimmed !== account.label)) {
      setRenaming(true);
      try {
        await renameAccount(account.id, trimmed);
      } finally {
        setRenaming(false);
      }
    }
    setEditingLabel(false);
  };

  const content = (
    <>
      <aside
        ref={panelRef}
        role="dialog"
        aria-modal="false"
        aria-label={t("drawer.detailAria", { label: accountDisplayLabel(account, t, adapters) })}
        tabIndex={-1}
        className={`fixed top-0 right-0 z-[50] flex h-full w-[380px] max-w-[92vw] flex-col border-l border-zinc-200/80 bg-white shadow-[-16px_0_40px_-24px_rgba(15,23,42,0.28)] outline-none dark:border-white/[0.08] dark:bg-[var(--surface-sidebar)] ${
          isClosing ? "pointer-events-none animate-slide-out-r" : "animate-slide-in-r"
        }`}
      >
        <header className="flex shrink-0 items-start gap-2.5 border-b border-zinc-200/70 px-4 py-3.5 dark:border-white/[0.07]">
          <ToolBrandIcon toolId={account.toolId} size="sm" decorative />
          <div className="min-w-0 flex-1">
            {editingLabel ? (
              <div className="flex items-center gap-1">
                <input
                  type="text"
                  value={labelDraft}
                  disabled={renaming}
                  onChange={(e) => setLabelDraft(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault();
                      void handleSaveRename();
                    } else if (e.key === "Escape") {
                      e.stopPropagation();
                      setLabelDraft(account.label);
                      setEditingLabel(false);
                    }
                  }}
                  placeholder={
                    account.accountName
                      ? t("drawer.renamePlaceholderRestore", { name: account.accountName })
                      : t("drawer.renamePlaceholder")
                  }
                  aria-label={t("drawer.renameEditAria")}
                  autoFocus
                  className="field-input min-w-0 flex-1 py-0.5 text-xs font-medium"
                />
                <button
                  type="button"
                  disabled={renaming}
                  onClick={() => void handleSaveRename()}
                  aria-label={t("drawer.renameSaveAria")}
                  className="btn btn-icon btn-primary h-6 w-6 !p-0"
                >
                  {renaming ? (
                    <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                  ) : (
                    <Check className="h-3 w-3" aria-hidden="true" />
                  )}
                </button>
                <button
                  type="button"
                  disabled={renaming}
                  onClick={() => {
                    setLabelDraft(account.label);
                    setEditingLabel(false);
                  }}
                  aria-label={t("drawer.renameCancelAria")}
                  className="btn btn-icon btn-secondary h-6 w-6 !p-0"
                >
                  <X className="h-3 w-3" aria-hidden="true" />
                </button>
              </div>
            ) : (
              <div className="flex items-center gap-1">
                <h2 className="truncate text-section font-semibold tracking-tight text-zinc-900 dark:text-zinc-50">
                  {accountDisplayLabel(account, t, adapters)}
                </h2>
                <button
                  type="button"
                  onClick={() => {
                    setLabelDraft(account.label);
                    setEditingLabel(true);
                  }}
                  title={t("drawer.renameTitle")}
                  aria-label={t("drawer.renameAria", { label: accountDisplayLabel(account, t, adapters) })}
                  className="shrink-0 rounded p-1 text-zinc-400 transition hover:bg-zinc-100 hover:text-zinc-800 dark:text-zinc-500 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
                >
                  <Pencil className="h-3 w-3" aria-hidden="true" />
                </button>
              </div>
            )}
            <div className="mt-0.5 flex items-center gap-1.5 text-label-xs text-zinc-500 dark:text-zinc-400">
              <span className="truncate">{toolMeta.name}</span>
              {account.latestQuota?.planName && (
                <>
                  <span aria-hidden="true" className="text-zinc-300 dark:text-zinc-600">·</span>
                  <span className="truncate">
                    {localizeBackendError(account.latestQuota.planName)}
                  </span>
                </>
              )}
              <span aria-hidden="true" className="text-zinc-300 dark:text-zinc-600">·</span>
              <span className={`inline-flex items-center gap-1 ${TONE_TEXT[status.tone]}`}>
                <span className={`h-1.5 w-1.5 rounded-full ${TONE_DOT[status.tone]}`} aria-hidden="true" />
                {status.label}
              </span>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label={t("drawer.closeAria")}
            className="btn btn-icon btn-ghost -mr-1 h-7 w-7 shrink-0 !p-0"
          >
            <X className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </header>

        <div className="min-h-0 flex-1 overflow-y-auto">
          {(needsRecovery || missingApiToken) && (
            <section className="border-b border-amber-500/25 bg-amber-500/[0.08] px-4 py-3 dark:border-amber-400/20 dark:bg-amber-500/10">
              <div className="flex items-start gap-2 text-xs text-amber-900 dark:text-amber-200">
                <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400" aria-hidden="true" />
                <div className="min-w-0 flex-1">
                  <div className="font-medium">
                    {missingApiToken
                      ? t("drawer.missingApiToken")
                      : account.status === "expired"
                        ? t("drawer.expiredHint")
                        : t("drawer.riskHint")}
                  </div>
                  <div className="mt-2 flex flex-wrap items-center gap-1.5">
                    {onOpenBindModal && (
                      <>
                        <button
                          type="button"
                          onClick={() => onOpenBindModal(account, "webview_oauth")}
                          className="btn btn-xs btn-primary gap-1"
                        >
                          <Globe className="h-3 w-3" aria-hidden="true" />
                          {missingApiToken ? t("card.onlineAuth") : t("card.reauth")}
                        </button>
                        <button
                          type="button"
                          onClick={() => onOpenBindModal(account, "token_paste")}
                          className="btn btn-xs btn-secondary gap-1"
                        >
                          <ClipboardPaste className="h-3 w-3" aria-hidden="true" />
                          {t("card.pasteCred")}
                        </button>
                      </>
                    )}
                    {needsRecovery && (
                      <button
                        type="button"
                        disabled={recovering || busy}
                        onClick={() => {
                          setRecovering(true);
                          void recoverAccount(account.id).finally(() => setRecovering(false));
                        }}
                        className="btn btn-xs btn-secondary gap-1"
                      >
                        <RotateCcw className={`h-3 w-3 ${recovering ? "animate-spin" : ""}`} aria-hidden="true" />
                        {recovering ? t("card.recovering") : t("card.retryRecover")}
                      </button>
                    )}
                  </div>
                </div>
              </div>
            </section>
          )}
          {/* 额度 */}
          <section className="border-b border-zinc-200/70 px-4 py-3.5 dark:border-white/[0.07]">
            <div className="mb-2 flex items-center justify-between">
              <h3 className="text-xs font-semibold text-zinc-500 dark:text-zinc-400">
                {t("drawer.sectionQuota")}
              </h3>
              <button
                type="button"
                onClick={() => {
                  setRefreshing(true);
                  void refreshAccountQuota(account.id).finally(() => setRefreshing(false));
                }}
                disabled={refreshing || busy || caps?.supportsQuotaQuery === false}
                className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-label-xs font-medium text-zinc-500 transition hover:bg-zinc-100 hover:text-zinc-800 disabled:opacity-40 dark:text-zinc-400 dark:hover:bg-white/[0.06] dark:hover:text-zinc-100"
              >
                {refreshing ? (
                  <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                ) : (
                  <RefreshCw className="h-3 w-3" aria-hidden="true" />
                )}
                {t("card.query")}
              </button>
            </div>

            {buckets.length > 0 ? (
              <div className="divide-y divide-zinc-100 dark:divide-white/[0.05]">
                {buckets.map((b) => {
                  const isClaimBucket =
                    account.toolId === "qoder_cn" && b.key === "daily_credits";
                  return (
                    <BucketRow
                      key={b.key}
                      quota={{
                        kind: isClaimBucket
                          ? "claim"
                          : b.unit === "%"
                            ? "percent"
                            : b.hasTotal === false
                              ? "balance"
                              : b.total > 0
                                ? "ratio"
                                : "balance",
                        pct: isClaimBucket
                          ? null
                          : b.unit === "%"
                            ? Math.max(0, Math.min(100, Math.round(b.remaining)))
                            : b.hasTotal === false || b.total <= 0
                              ? null
                              : Math.max(0, Math.min(100, Math.round((b.remaining / b.total) * 100))),
                        remaining: b.remaining,
                        total: b.total,
                        unit: b.unit,
                        extraBuckets: 0,
                        bucketLabel: b.label,
                      }}
                    />
                  );
                })}
              </div>
            ) : (
              <p className="text-label-xs text-zinc-500 dark:text-zinc-400">
                {t("drawer.noQuota")}
              </p>
            )}

            <p
              className={`mt-2 text-label-xs ${
                stale ? "text-amber-700 dark:text-amber-300" : "text-zinc-400 dark:text-zinc-500"
              }`}
            >
              {account.latestQuota?.fetchedAt
                ? `${t("drawer.syncLabel", { time: formatRelativeSyncTime(account.latestQuota.fetchedAt) })}${stale ? t("drawer.staleSuffix") : ""}`
                : t("drawer.neverSynced")}
            </p>
          </section>

          {/* 身份 */}
          <section className="border-b border-zinc-200/70 px-4 py-3.5 dark:border-white/[0.07]">
            <h3 className="mb-2 text-xs font-semibold text-zinc-500 dark:text-zinc-400">
              {t("drawer.sectionIdentity")}
            </h3>
            <dl className="space-y-1.5 text-label-xs">
              <div className="flex items-baseline justify-between gap-3">
                <dt className="shrink-0 text-zinc-500 dark:text-zinc-400">UID</dt>
                <dd className="truncate font-mono text-zinc-800 dark:text-zinc-200">
                  {account.uidMasked}
                </dd>
              </div>
              {account.emailMasked && (
                <div className="flex items-baseline justify-between gap-3">
                  <dt className="shrink-0 text-zinc-500 dark:text-zinc-400">{t("drawer.email")}</dt>
                  <dd className="truncate font-mono text-zinc-800 dark:text-zinc-200">
                    {account.emailMasked}
                  </dd>
                </div>
              )}
              {account.deviceIdMasked && (
                <div className="flex items-baseline justify-between gap-3">
                  <dt className="shrink-0 text-zinc-500 dark:text-zinc-400">{t("drawer.device")}</dt>
                  <dd className="flex min-w-0 items-center gap-1 truncate font-mono text-zinc-800 dark:text-zinc-200">
                    <Cpu className="h-3 w-3 shrink-0 text-zinc-400" aria-hidden="true" />
                    {account.deviceIdMasked}
                    {account.deviceType ? ` · ${account.deviceType}` : ""}
                  </dd>
                </div>
              )}
              {account.renewalMode && (
                <div className="flex items-baseline justify-between gap-3">
                  <dt className="shrink-0 text-zinc-500 dark:text-zinc-400">{t("drawer.renewal")}</dt>
                  <dd className="truncate text-zinc-800 dark:text-zinc-200">
                    {RENEWAL_LABEL[account.renewalMode]
                      ? t(RENEWAL_LABEL[account.renewalMode]!)
                      : account.renewalMode}
                  </dd>
                </div>
              )}
              {(() => {
                // 凭据有效期直接暴露在详情里：用户不需要等到「突然过期」才发现
                const raw = account.credentialExpiresAt;
                const ms = raw ? Date.parse(raw) : NaN;
                if (!Number.isFinite(ms)) return null;
                if (nowMs === null) return null;
                const leftMin = Math.round((ms - nowMs) / 60000);
                const tone =
                  leftMin <= 30
                    ? "text-rose-700 dark:text-rose-300"
                    : leftMin <= 120
                      ? "text-amber-700 dark:text-amber-300"
                      : "text-zinc-800 dark:text-zinc-200";
                return (
                  <div className="flex items-baseline justify-between gap-3">
                    <dt className="shrink-0 text-zinc-500 dark:text-zinc-400">{t("drawer.credential")}</dt>
                    <dd
                      className={`truncate ${tone}`}
                      title={formatDateTime(ms)}
                    >
                      {leftMin <= 0 ? t("drawer.credExpired") : t("drawer.credRemaining", { time: humanizeMinutes(leftMin) })}
                    </dd>
                  </div>
                );
              })()}
              <div className="flex items-baseline justify-between gap-3">
                <dt className="shrink-0 text-zinc-500 dark:text-zinc-400">{t("drawer.local")}</dt>
                <dd className="truncate text-zinc-800 dark:text-zinc-200">
                  {account.isActiveOnClient ? t("drawer.localMounted") : t("drawer.localUnmounted")}
                </dd>
              </div>
            </dl>
          </section>

          {/* 能力 */}
          <section className="border-b border-zinc-200/70 px-4 py-3.5 dark:border-white/[0.07]">
            <h3 className="mb-2 text-xs font-semibold text-zinc-500 dark:text-zinc-400">
              {t("drawer.sectionCaps")}
            </h3>
            <div className="flex flex-wrap gap-x-3.5 gap-y-1.5">
              <CapabilityChip enabled={Boolean(caps?.supportsClientSwitch)} icon={ArrowLeftRight} label={t("card.capSwitch")} />
              <CapabilityChip enabled={Boolean(caps?.supportsQuotaQuery)} icon={RefreshCw} label={t("card.capQuery")} />
              <CapabilityChip enabled={Boolean(caps?.supportsDailyClaim)} icon={Sparkles} label={t("card.capClaim")} />
              <CapabilityChip
                enabled={Boolean(caps?.authMethods?.includes("webview_oauth"))}
                icon={Globe}
                label={t("drawer.capOAuth")}
              />
              <CapabilityChip
                enabled={Boolean(caps?.authMethods?.includes("token_paste"))}
                icon={KeyRound}
                label={t("drawer.capPaste")}
              />
            </div>
          </section>

          {/* 最近操作 */}
          <section className="px-4 py-3.5">
            <h3 className="mb-2 text-xs font-semibold text-zinc-500 dark:text-zinc-400">
              {t("drawer.sectionLogs")}
            </h3>
            {recentLogs.length > 0 ? (
              <ul className="space-y-1.5">
                {recentLogs.map((log) => (
                  <li key={log.id} className="flex items-baseline gap-2 text-xs">
                    <span className="w-10 shrink-0 font-mono text-label-xs tabular-nums text-zinc-400 dark:text-zinc-500">
                      {formatTime(log.createdAt)}
                    </span>
                    <span className="shrink-0 text-zinc-600 dark:text-zinc-300">
                      {ACTION_LABEL[log.actionType]
                        ? t(ACTION_LABEL[log.actionType]!)
                        : log.actionType}
                    </span>
                    <span
                      className={`truncate ${
                        log.resultStatus === "success"
                          ? "text-emerald-700 dark:text-emerald-300"
                          : log.resultStatus === "failed"
                            ? "text-rose-700 dark:text-rose-300"
                            : "text-zinc-400 dark:text-zinc-500"
                      }`}
                      title={formatLogMessage(log, resolvedLocale)}
                    >
                      {log.resultStatus === "success" ? t("drawer.logSuccess") : log.resultStatus === "failed" ? t("drawer.logFailed") : t("drawer.logSkipped")}
                    </span>
                  </li>
                ))}
              </ul>
            ) : (
              <p className="text-label-xs text-zinc-500 dark:text-zinc-400">{t("drawer.noLogs")}</p>
            )}
          </section>
        </div>

        <footer className="flex shrink-0 items-center gap-1.5 border-t border-zinc-200/70 bg-zinc-50/60 px-4 py-3 dark:border-white/[0.07] dark:bg-white/[0.02]">
          {claim === "ready" || claim === "verify" ? (
            <button
              type="button"
              onClick={() => {
                if (isManualClaimOnlyTool(account.toolId)) {
                  setManualClaimOpen(true);
                } else {
                  void claimDailyBatch([account.id]);
                }
              }}
              disabled={busy}
              className="btn btn-sm btn-primary gap-1"
            >
              <Sparkles className="h-3 w-3" aria-hidden="true" />
              {t("card.claim")}
            </button>
          ) : caps?.supportsClientSwitch &&
            !account.isActiveOnClient &&
            account.status !== "disabled" &&
            account.hasLocalSnapshot !== false ? (
            <button
              type="button"
              onClick={() => requestColdSwitch(account)}
              disabled={busy}
              className="btn btn-sm btn-primary gap-1"
            >
              <ArrowLeftRight className="h-3 w-3" aria-hidden="true" />
              {t("card.switchToClient")}
            </button>
          ) : null}

          <button
            type="button"
            onClick={() => void launchToolClient(account.toolId)}
            className="btn btn-sm btn-secondary gap-1"
          >
            {t("card.openClient")}
          </button>

          <span className="flex-1" />

          <OverflowMenu
            label={t("card.menuManage", { label: accountDisplayLabel(account, t, adapters) })}
            items={[
              {
                label: account.status === "disabled" ? t("card.menuEnable") : t("card.menuDisable"),
                icon: account.status === "disabled" ? PlayCircle : PauseCircle,
                onSelect: () => void toggleAccountDisabled(account.id),
              },
              {
                label: t("card.menuDelete"),
                icon: Trash2,
                danger: true,
                onSelect: () => setConfirmDelete(true),
              },
            ]}
          />
        </footer>
      </aside>

      <ConfirmDialog
        open={confirmDelete}
        title={t("ledger.deleteTitle")}
        description={t("ledger.deleteDesc", { label: accountDisplayLabel(account, t, adapters), uid: account.uidMasked })}
        confirmLabel={t("common.delete")}
        danger
        onCancel={() => setConfirmDelete(false)}
        onConfirm={() => {
          setConfirmDelete(false);
          onClose();
          void deleteAccount(account.id);
        }}
      />

      <DoubaoManualClaimModal
        account={manualClaimOpen ? account : null}
        onClose={() => setManualClaimOpen(false)}
      />
    </>
  );

  return typeof document !== "undefined" ? createPortal(content, document.body) : content;
}
