import { AlertTriangle, CheckCircle2, Info, Loader2, X } from "lucide-react";
import { useFeedback } from "../context/QwitchContext";
import { useI18n } from "../i18n";
import { batchOutcome } from "../domain/batchOutcome";
import { batchSummaryOutcome, renderBatchProgressSummary } from "../domain/batchSummary";
import { localizeBackendError } from "../i18n/backendErrors";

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
  // 结构化 summary 优先（按当前语种渲染），缺省回退后端中文成品串 summaryText
  const structuredSummary = renderBatchProgressSummary(batchProgress);
  const fallbackSummary = localizeBackendError(batchProgress.summaryText ?? "").trim();
  const outcome = batchProgress.summary
    ? batchSummaryOutcome(batchProgress.summary)
    : batchOutcome(batchProgress.summaryText ?? "", batchProgress.outcome);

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
    statusLine = structuredSummary ?? (fallbackSummary || t("batch.jitterWait", { secs }));
    inlineLabel = t("batch.jitterWaitInline", { secs });
  } else if (batchProgress.phase === "switching") {
    const label = batchProgress.currentLabel ?? "";
    statusLine = t("batch.switching", { label });
    inlineLabel = t("batch.switchingInline", { label });
  } else if (batchProgress.phase === "restoring") {
    statusLine = structuredSummary ?? (fallbackSummary || t("batch.restoring"));
    inlineLabel = t("batch.restoringInline");
  } else {
    statusLine =
      structuredSummary ??
      (fallbackSummary || (isRefresh ? t("batch.doneRefresh") : t("batch.doneClaim")));
    inlineLabel = statusLine;
  }

  if (inline) {
    if (!batchProgress.running) {
      const hasFailure = outcome === "failure";
      const allSkipped = outcome === "all-skipped";
      return (
        <div
          role="status"
          aria-live="polite"
          title={statusLine}
          className={`inline-flex h-[30px] max-w-[260px] items-center gap-1.5 rounded-[var(--radius-control)] border px-2.5 text-xs leading-5 ${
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
        className="relative inline-flex h-[30px] max-w-[260px] items-center overflow-hidden rounded-[var(--radius-control)] border border-zinc-200/90 bg-white px-2.5 text-xs leading-5 shadow-2xs dark:border-zinc-700/80 dark:bg-zinc-900"
      >
        <div
          role="progressbar"
          aria-label={isRefresh ? t("batch.progressRefreshAria") : t("batch.progressClaimAria")}
          aria-valuenow={pct}
          aria-valuemin={0}
          aria-valuemax={100}
          className="pointer-events-none absolute inset-x-0 top-0 bottom-0 origin-left bg-brand-500/[0.11] transition-transform duration-300 ease-out dark:bg-brand-400/[0.15]"
          style={{ transform: `scaleX(${pct / 100})` }}
        />
        <div className="relative z-10 flex min-w-0 items-center gap-2">
          <Loader2
            className="h-3.5 w-3.5 shrink-0 animate-spin text-brand-600 dark:text-brand-400"
            aria-hidden="true"
          />
          <span className="max-w-[116px] truncate font-medium text-zinc-700 dark:text-zinc-200">
            {inlineLabel}
          </span>
          <span className="shrink-0 font-mono text-label-xs font-medium tabular-nums text-brand-700 dark:text-brand-300">
            {batchProgress.completed}/{batchProgress.total}
          </span>
        </div>
      </div>
    );
  }

  if (!batchProgress.running) {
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
              : "border-emerald-500/25 tone-success dark:border-emerald-400/25"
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
            <span className="text-label-xs opacity-70">{t("batch.autoCollapse")}</span>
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

        <span className="badge badge-brand shrink-0 tabular-nums">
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
          className="h-full w-full origin-left rounded-full bg-brand-500 transition-transform duration-300 ease-[var(--ease-soft)]"
          style={{ transform: `scaleX(${pct / 100})` }}
        />
      </div>
    </div>
  );
}
