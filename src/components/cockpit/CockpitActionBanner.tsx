import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { AlertTriangle, ArrowLeftRight, PauseCircle, RotateCcw, X } from "lucide-react";
import { useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import { useToastActions } from "../../context/QwitchContext";
import type { CockpitAlertDto, CockpitSnapshot } from "../../types/qwitch";
import {
  cockpitClearOverride,
  cockpitDismissAlert,
  cockpitGetSnapshot,
  cockpitQuickSwitch,
  cockpitResumeAgent,
} from "./cockpitApi";

function formatShortTime(iso?: string | null): string | null {
  if (!iso) return null;
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return null;
  return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

export function CockpitActionBanner({ initialSnapshot }: { initialSnapshot?: CockpitSnapshot | null }) {
  const { t } = useI18n();
  const { showToast } = useToastActions();
  const [snapshot, setSnapshot] = useState<CockpitSnapshot | null>(initialSnapshot ?? null);
  const [busyKey, setBusyKey] = useState<string | null>(null);

  useEffect(() => {
    if (initialSnapshot !== undefined) {
      setSnapshot(initialSnapshot);
      return;
    }
    const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
    if (!isTauri) return;

    let disposed = false;
    void cockpitGetSnapshot()
      .then((snap) => {
        if (!disposed) setSnapshot(snap);
      })
      .catch(() => {
        // 静默忽略启动早期未就绪
      });

    let unlistenSnap: (() => void) | undefined;
    let unlistenAlert: (() => void) | undefined;
    void listen<CockpitSnapshot>("cockpit://snapshot", (event) => {
      if (!disposed) setSnapshot(event.payload);
    }).then((fn) => {
      if (disposed) fn();
      else unlistenSnap = fn;
    });
    void listen<CockpitAlertDto>("cockpit://alert", (event) => {
      if (disposed) return;
      setSnapshot((prev) => {
        if (!prev) return prev;
        const deduped = prev.activeAlerts.filter((a) => a.dedupKey !== event.payload.dedupKey);
        return { ...prev, activeAlerts: [event.payload, ...deduped].slice(0, 10) };
      });
    }).then((fn) => {
      if (disposed) fn();
      else unlistenAlert = fn;
    });

    return () => {
      disposed = true;
      unlistenSnap?.();
      unlistenAlert?.();
    };
  }, [initialSnapshot]);

  const runAction = useCallback(
    async (key: string, fn: () => Promise<CockpitSnapshot>) => {
      setBusyKey(key);
      try {
        const next = await fn();
        setSnapshot(next);
      } catch (err) {
        showToast(localizeBackendError(String(err)), "error");
      } finally {
        setBusyKey(null);
      }
    },
    [showToast]
  );

  if (!snapshot) return null;
  const hasPaused = snapshot.pausedAgents.length > 0;
  const hasOverrides = snapshot.activeOverrides.length > 0;
  const hasAlerts = snapshot.activeAlerts.length > 0;
  if (!hasPaused && !hasOverrides && !hasAlerts) return null;

  const agentDisplayName = (agentId: string): string =>
    snapshot.connectedAgents?.find((agent) => agent.agentId === agentId)?.agentName ||
    agentId;

  return (
    <section
      role="region"
      aria-label={t("cockpit.banner.ariaLabel")}
      className="flex shrink-0 flex-col gap-1.5 border-b border-zinc-200 bg-zinc-50 px-4 py-2 text-xs dark:border-white/[0.08] dark:bg-[var(--surface-panel)]"
    >
      {snapshot.pausedAgents.map((agentId) => (
        <div
          key={`paused-${agentId}`}
          className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-red-500/25 bg-red-500/10 px-2.5 py-1.5 text-red-800 dark:text-red-300"
        >
          <div className="flex min-w-0 flex-wrap items-center gap-1.5">
            <PauseCircle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            <span className="font-medium">
              {t("cockpit.banner.pausedLabel", { agent: agentDisplayName(agentId) })}
            </span>
            <span className="text-[11px] opacity-80">{t("cockpit.banner.pausedHint")}</span>
          </div>
          <button
            type="button"
            disabled={busyKey === `resume-${agentId}`}
            onClick={() => void runAction(`resume-${agentId}`, () => cockpitResumeAgent(agentId))}
            className="btn btn-xs btn-secondary shrink-0"
          >
            {t("cockpit.banner.resume")}
          </button>
        </div>
      ))}

      {snapshot.activeOverrides.map((ov) => (
        <div
          key={`ov-${ov.poolId}-${ov.modelId}`}
          className={`flex flex-wrap items-center justify-between gap-2 rounded-lg border px-2.5 py-1.5 ${
            ov.previousRecovered
              ? "border-emerald-500/30 bg-emerald-500/10 text-emerald-800 dark:text-emerald-300"
              : "border-brand-500/25 bg-brand-500/10 text-brand-900 dark:text-brand-200"
          }`}
        >
          <div className="flex min-w-0 flex-wrap items-center gap-1.5">
            <ArrowLeftRight className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            <span className="font-medium">
              {t("cockpit.banner.overrideLabel", {
                model: ov.modelId,
                pinned: ov.pinnedAccountLabel,
              })}
            </span>
            {ov.previousRecovered && (
              <span className="font-medium">
                · {t("cockpit.banner.overrideRecovered", { previous: ov.previousAccountLabel })}
              </span>
            )}
            {!ov.effective && (
              <span className="text-[11px] opacity-80">
                · {t("cockpit.banner.overrideIneffective")}
              </span>
            )}
          </div>
          <button
            type="button"
            disabled={busyKey === `clear-${ov.poolId}-${ov.modelId}`}
            onClick={() =>
              void runAction(`clear-${ov.poolId}-${ov.modelId}`, () =>
                cockpitClearOverride({ poolId: ov.poolId, modelId: ov.modelId })
              )
            }
            className="btn btn-xs btn-secondary shrink-0 gap-1"
          >
            <RotateCcw className="h-3 w-3 shrink-0" aria-hidden="true" />
            {t("cockpit.banner.switchBack", { previous: ov.previousAccountLabel })}
          </button>
        </div>
      ))}

      {snapshot.activeAlerts.map((alert) => {
        const bucketPart = alert.bucketLabel
          ? ` [${localizeBackendError(alert.bucketLabel)}]`
          : "";
        const fetchedTime = formatShortTime(alert.fetchedAt);
        const resetTime = formatShortTime(alert.resetAt);
        const headline =
          alert.kind === "recovery"
            ? alert.recoveryReason === "window_elapsed"
              ? t("cockpit.banner.alertRecoveryWindow", {
                  account: alert.accountLabel,
                  model: alert.modelId ?? "",
                })
              : t("cockpit.banner.alertRecovery", {
                  account: alert.accountLabel,
                  model: alert.modelId ?? "",
                })
            : alert.kind === "upstream_error"
              ? t("cockpit.banner.alertUpstreamError", { account: alert.accountLabel })
              : t("cockpit.banner.alertLowQuota", {
                  account: alert.accountLabel,
                  bucket: bucketPart,
                  quota: localizeBackendError(alert.quotaText),
                });

        return (
          <div
            key={alert.id}
            className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-amber-500/30 bg-amber-500/10 px-2.5 py-1.5 text-amber-900 dark:text-amber-200"
          >
            <div className="flex min-w-0 flex-wrap items-center gap-1.5">
              <AlertTriangle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              <span className="font-medium">{headline}</span>
              {resetTime && (
                <span className="text-[11px] opacity-80">
                  · {t("cockpit.banner.resetAt", { time: resetTime })}
                </span>
              )}
              {fetchedTime && (
                <span className="text-[11px] opacity-80">
                  · {t("cockpit.banner.fetchedAt", { time: fetchedTime })}
                </span>
              )}
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              {alert.kind === "recovery" && alert.poolId && alert.modelId && (
                <button
                  type="button"
                  disabled={busyKey === `alert-clear-${alert.id}`}
                  onClick={() =>
                    void runAction(`alert-clear-${alert.id}`, () =>
                      cockpitClearOverride({
                        poolId: alert.poolId!,
                        modelId: alert.modelId!,
                      })
                    )
                  }
                  className="btn btn-xs btn-secondary"
                >
                  {t("cockpit.banner.switchBack", {
                    previous: alert.previousAccountLabel ?? alert.accountLabel,
                  })}
                </button>
              )}
              {alert.kind !== "recovery" &&
                alert.poolId &&
                alert.modelId &&
                alert.recommendedAccountId && (
                  <button
                    type="button"
                    disabled={busyKey === `alert-switch-${alert.id}`}
                    onClick={() =>
                      void runAction(`alert-switch-${alert.id}`, () =>
                        cockpitQuickSwitch({
                          poolId: alert.poolId!,
                          modelId: alert.modelId!,
                          targetAccountId: alert.recommendedAccountId!,
                          previousAccountId: alert.accountId,
                        })
                      )
                    }
                    className="btn btn-xs btn-primary"
                  >
                    {t("cockpit.banner.switchTo", {
                      account: alert.recommendedAccountLabel ?? alert.recommendedAccountId,
                    })}
                  </button>
                )}
              <button
                type="button"
                aria-label={t("cockpit.banner.dismiss")}
                title={t("cockpit.banner.dismiss")}
                disabled={busyKey === `dismiss-${alert.id}`}
                onClick={() =>
                  void runAction(`dismiss-${alert.id}`, () => cockpitDismissAlert(alert.id))
                }
                className="btn btn-icon btn-ghost h-6 w-6"
              >
                <X className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            </div>
          </div>
        );
      })}
    </section>
  );
}
