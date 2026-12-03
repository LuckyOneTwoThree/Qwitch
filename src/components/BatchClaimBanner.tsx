import { AlertTriangle, CheckCircle2, Info, Loader2, X } from "lucide-react";
import { useFeedback } from "../context/QwitchContext";
import { useI18n } from "../i18n";

/** 批量完成的视觉归类：失败（异常/失败字样）、全部跳过（无一成功）、成功。
 *  旧的实现只认「异常/失败」，冷切批次全部被跳过时（如豆包缺快照、已签过）
 *  也会显示绿色成功样式，用户会误以为「打开了客户端但什么都没发生」是成功。 */
export function batchOutcome(
  statusLine: string,
  isRefresh: boolean,
  explicitOutcome?: "success" | "failure" | "all-skipped"
): "failure" | "all-skipped" | "success" {
  if (explicitOutcome) return explicitOutcome;
  if (!isRefresh) {
    // 兼容三语摘要：历史/兜底路径可能没有 explicitOutcome，
    // 不能只认中文「异常/失败」，否则英文与繁中会被误判为成功。
    if (
      /异常\s+[1-9]/.test(statusLine) ||
      statusLine.includes("失败") ||
      statusLine.includes("失敗") ||
      /failed\s+[1-9]/i.test(statusLine)
    ) {
      return "failure";
    }
    const claimed = Number(
      statusLine.match(/成功\s+(\d+)/)?.[1] ??
        statusLine.match(/succeeded\s+(\d+)/i)?.[1] ??
        1
    );
    const skipped = Number(
      statusLine.match(/跳过\s+(\d+)/)?.[1] ??
        statusLine.match(/跳過\s+(\d+)/)?.[1] ??
        statusLine.match(/skipped\s+(\d+)/i)?.[1] ??
        0
    );
    if (claimed === 0 && skipped > 0) {
      return "all-skipped";
    }
  }
  return "success";
}

export function BatchClaimBanner({
  compact = false,
  inline = false,
}: {
  compact?: boolean;
  inline?: boolean;
}) {
  const { batchProgress, dismissBatchProgress } = useFeedback();
  const { t } = useI18n();
  if (!batchProgress) return null;

  const pct =
    batchProgress.total > 0
      ? Math.round((batchProgress.completed / batchProgress.total) * 100)
      : 0;
  const isRefresh = batchProgress.action === "refresh";

  let statusLine = "";
  let inlineLabel = "";
  if (batchProgress.phase === "checking") {
    const label = batchProgress.currentLabel ?? "";
    statusLine = isRefresh
      ? t("batch.checkingRefresh", { label })
      : t("batch.checkingClaim", { label });
    inlineLabel = isRefresh
      ? t("batch.checkingRefreshInline", { label })
      : t("batch.checkingClaimInline", { label });
  } else if (batchProgress.phase === "claiming") {
    const label = batchProgress.currentLabel ?? "";
    statusLine = t("batch.claiming", { label });
    inlineLabel = t("batch.claimingInline", { label });
  } else if (batchProgress.phase === "jitter_wait") {
    const secs =
      typeof batchProgress.jitterSeconds === "number"
        ? batchProgress.jitterSeconds.toFixed(1)
        : "2.0";
    statusLine = batchProgress.summaryText?.trim() || t("batch.jitterWait", { secs });
    inlineLabel = t("batch.jitterWaitInline", { secs });
  } else if (batchProgress.phase === "switching") {
    const label = batchProgress.currentLabel ?? "";
    statusLine = t("batch.switching", { label });
    inlineLabel = t("batch.switchingInline", { label });
  } else if (batchProgress.phase === "restoring") {
    statusLine = batchProgress.summaryText?.trim() || t("batch.restoring");
    inlineLabel = t("batch.restoringInline");
  } else {
    statusLine =
      batchProgress.summaryText ?? (isRefresh ? t("batch.doneRefresh") : t("batch.doneClaim"));
    inlineLabel = statusLine;
  }

  if (inline) {
    if (!batchProgress.running) {
      const outcome = batchOutcome(statusLine, isRefresh, batchProgress.outcome);
      const hasFailure = outcome === "failure";
      const allSkipped = outcome === "all-skipped";
      return (
        <div
          role="status"
          aria-live="polite"
          title={statusLine}
          className={`inline-flex h-[34px] max-w-[240px] items-center gap-1.5 rounded-[var(--radius-control)] border px-2.5 text-xs leading-5 ${
            hasFailure
              ? "border-amber-500/30 bg-amber-50/80 text-amber-900 dark:border-amber-400/25 dark:bg-amber-500/12 dark:text-amber-200"
              : allSkipped
                ? "border-zinc-300/80 bg-zinc-100/80 text-zinc-700 dark:border-zinc-600/40 dark:bg-zinc-800/70 dark:text-zinc-300"
                : "border-brand-500/25 bg-brand-50/80 text-brand-800 dark:border-brand-400/25 dark:bg-brand-500/12 dark:text-brand-200"
          }`}
        >
          {hasFailure ? (
            <AlertTriangle
              className="h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400"
              aria-hidden="true"
            />
          ) : allSkipped ? (
            <Info
              className="h-3.5 w-3.5 shrink-0 text-zinc-500 dark:text-zinc-400"
              aria-hidden="true"
            />
          ) : (
            <CheckCircle2
              className="h-3.5 w-3.5 shrink-0 text-brand-600 dark:text-brand-400"
              aria-hidden="true"
            />
          )}
          <span className="truncate font-medium">{inlineLabel}</span>
          <button
            type="button"
            onClick={dismissBatchProgress}
            aria-label={t("batch.dismissAria")}
            className="-mr-0.5 inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-md opacity-65 transition hover:bg-black/5 hover:opacity-100 dark:hover:bg-white/10"
          >
            <X className="h-3 w-3" aria-hidden="true" />
          </button>
        </div>
      );
    }

    return (
      <div
        role="status"
        aria-live="polite"
        title={statusLine}
        className="relative inline-flex h-[34px] max-w-[240px] items-center overflow-hidden rounded-[var(--radius-control)] border border-zinc-200/90 bg-white px-2.5 text-xs leading-5 shadow-2xs dark:border-zinc-700/80 dark:bg-zinc-900"
      >
        <div
          role="progressbar"
          aria-label={isRefresh ? t("batch.progressRefreshAria") : t("batch.progressClaimAria")}
          aria-valuenow={pct}
          aria-valuemin={0}
          aria-valuemax={100}
          className="pointer-events-none absolute inset-y-0 left-0 bg-brand-500/[0.11] transition-[width] duration-300 ease-out dark:bg-brand-400/[0.15]"
          style={{ width: `${pct}%` }}
        />
        <div className="relative z-10 flex min-w-0 items-center gap-2">
          <Loader2
            className="h-3.5 w-3.5 shrink-0 animate-spin text-brand-600 dark:text-brand-400"
            aria-hidden="true"
          />
          <span className="max-w-[116px] truncate font-medium text-zinc-700 dark:text-zinc-200">
            {inlineLabel}
          </span>
          <span className="shrink-0 font-mono text-[11px] font-medium tabular-nums text-brand-700 dark:text-brand-300">
            {batchProgress.completed}/{batchProgress.total}
          </span>
        </div>
      </div>
    );
  }

  if (!batchProgress.running) {
    const outcome = batchOutcome(statusLine, isRefresh, batchProgress.outcome);
    const hasFailure = outcome === "failure";
    const allSkipped = outcome === "all-skipped";

    return (
      <div
        role="status"
        aria-live="polite"
        className={`flex items-center justify-between gap-2 rounded-lg border transition-[background-color,border-color,color] duration-150 ${
          compact ? "px-2.5 py-1.5" : "px-3 py-1.5"
        } ${
          hasFailure
            ? "border-amber-500/25 bg-amber-500/[0.08] text-amber-900 dark:border-amber-400/25 dark:bg-amber-500/10 dark:text-amber-200"
            : allSkipped
              ? "border-zinc-300/70 bg-zinc-500/[0.05] text-zinc-700 dark:border-zinc-600/40 dark:bg-zinc-700/25 dark:text-zinc-300"
              : "border-emerald-500/25 bg-emerald-500/[0.08] text-emerald-900 dark:border-emerald-400/25 dark:bg-emerald-500/10 dark:text-emerald-200"
        }`}
      >
        <div className="flex min-w-0 items-center gap-1.5 text-xs">
          {hasFailure ? (
            <AlertTriangle
              className="h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400"
              aria-hidden="true"
            />
          ) : allSkipped ? (
            <Info
              className="h-3.5 w-3.5 shrink-0 text-zinc-500 dark:text-zinc-400"
              aria-hidden="true"
            />
          ) : (
            <CheckCircle2
              className="h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400"
              aria-hidden="true"
            />
          )}
          <span className="truncate font-medium">{statusLine}</span>
        </div>

        <div className="flex shrink-0 items-center gap-1.5">
          {!compact && (
            <span className="text-[11px] opacity-70">{t("batch.autoCollapse")}</span>
          )}
          <button
            type="button"
            onClick={dismissBatchProgress}
            aria-label={t("batch.dismissAria")}
            className="rounded-md p-0.5 opacity-70 transition hover:bg-black/5 hover:opacity-100 dark:hover:bg-white/10"
          >
            <X className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>
      </div>
    );
  }

  return (
    <div
      role="status"
      aria-live="polite"
      className={`rounded-lg border border-brand-500/20 bg-brand-500/[0.06] dark:border-brand-400/20 dark:bg-brand-500/10 ${
        compact ? "px-2.5 py-2" : "px-3 py-2"
      }`}
    >
      <div className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-1.5 text-xs">
          <Loader2
            className="h-3.5 w-3.5 shrink-0 animate-spin text-brand-600 dark:text-brand-400"
            aria-hidden="true"
          />
          <span className="truncate font-medium text-zinc-900 dark:text-zinc-100">
            {statusLine}
          </span>
          <span className="shrink-0 tabular-nums text-zinc-600 dark:text-zinc-400">
            ({batchProgress.completed}/{batchProgress.total})
          </span>
        </div>

        <span className="badge shrink-0 border-brand-500/25 bg-brand-500/12 tabular-nums text-brand-800 dark:text-brand-300">
          {pct}%
        </span>
      </div>

      <div
        role="progressbar"
        aria-label={
          isRefresh ? t("batch.progressRefreshAria") : t("batch.progressClaimAria")
        }
        aria-valuenow={pct}
        aria-valuemin={0}
        aria-valuemax={100}
        className="mt-1.5 h-1 w-full overflow-hidden rounded-full bg-brand-500/15 dark:bg-brand-400/15"
      >
        <div
          className="h-full rounded-full bg-brand-500 transition-[width] duration-300 ease-[var(--ease-soft)]"
          style={{ width: `${pct}%` }}
        />
      </div>
    </div>
  );
}
