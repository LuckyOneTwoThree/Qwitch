import type { AccountStatus, ClaimStatus } from "../types/qwitch";
import { useI18n } from "../i18n";

/**
 * 状态徽标统一使用 `.badge` 基元 + 语义色调，
 * 保证「正常 / 过期 / 风控 / 停用」四种状态在圆角、内边距、字重上完全一致。
 */
export function AccountStatusBadge({
  status,
  missingApiToken = false,
  missingLocalSnapshot = false,
  hideHealthy = false,
}: {
  status: AccountStatus;
  missingApiToken?: boolean;
  missingLocalSnapshot?: boolean;
  hideHealthy?: boolean;
}) {
  const { t } = useI18n();
  if (status === "active" && (missingApiToken || missingLocalSnapshot)) {
    const missingBoth = missingApiToken && missingLocalSnapshot;
    return (
      <span
        title={
          missingBoth
            ? t("status.missingBoth")
            : missingApiToken
              ? t("status.missingApiToken")
              : t("status.missingLocalSnapshot")
        }
        className="badge bg-amber-500/12 text-amber-800 dark:bg-amber-500/15 dark:text-amber-300"
      >
        <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-amber-500" aria-hidden="true" />
        {missingApiToken ? t("status.authPending") : t("status.linkPending")}
      </span>
    );
  }

  if (status === "active" && hideHealthy) {
    return (
      <span className="inline-flex items-center gap-1 text-[11px] font-medium text-emerald-700/85 dark:text-emerald-300/85">
        <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-emerald-500" aria-hidden="true" />
        {t("status.active")}
      </span>
    );
  }

  const styles: Record<AccountStatus, string> = {
    active: "bg-emerald-500/12 text-emerald-700 dark:bg-emerald-500/15 dark:text-emerald-300",
    expired: "bg-amber-500/12 text-amber-800 dark:bg-amber-500/15 dark:text-amber-300",
    risk_paused: "bg-rose-500/12 text-rose-700 dark:bg-rose-500/15 dark:text-rose-300",
    disabled: "bg-zinc-900/[0.06] text-zinc-600 dark:bg-white/[0.08] dark:text-zinc-300",
  };

  const labels: Record<AccountStatus, string> = {
    active: t("status.active"),
    expired: t("status.expired"),
    risk_paused: t("status.riskPaused"),
    disabled: t("status.disabled"),
  };

  return (
    <span className={`badge ${styles[status]}`}>
      <span
        className={`h-1.5 w-1.5 shrink-0 rounded-full ${
          status === "active"
            ? "bg-emerald-500"
            : status === "expired"
              ? "bg-amber-500"
              : status === "risk_paused"
                ? "bg-rose-500"
                : "bg-zinc-400"
        }`}
        aria-hidden="true"
      />
      {labels[status]}
    </span>
  );
}

export function ClaimStatusBadge({ status }: { status: ClaimStatus }) {
  const { t } = useI18n();
  if (status === "unsupported") {
    // 不能返回 null：账号没有签到任务时界面一片空白，会被误读成「已领」。
    return (
      <span className="text-[11px] font-medium text-zinc-400 dark:text-zinc-500">
        {t("status.claimUnsupported")}
      </span>
    );
  }

  if (status === "unknown") {
    return (
      <span className="text-[11px] font-medium text-zinc-500 dark:text-zinc-400">
        {t("status.claimUnknown")}
      </span>
    );
  }

  if (status === "available") {
    return (
      <span className="badge bg-sky-500/12 text-sky-700 dark:bg-sky-500/15 dark:text-sky-300">
        {t("status.claimAvailable")}
      </span>
    );
  }

  return (
    <span className="text-[11px] font-medium text-zinc-500 dark:text-zinc-400">
      {t("status.claimDone")}
    </span>
  );
}
