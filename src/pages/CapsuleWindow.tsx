import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  AlertTriangle,
  ArrowLeftRight,
  ExternalLink,
  Eye,
  EyeOff,
  Minimize2,
  MonitorOff,
  PanelRightClose,
  PauseCircle,
  Play,
  RotateCcw,
  Sparkles,
  X,
} from "lucide-react";
import { useI18n } from "../i18n";
import { localizeBackendError } from "../i18n/backendErrors";
import {
  capsuleHide,
  capsuleOpenMainTarget,
  capsuleSetExcludeCapture,
  capsuleSetMode,
  cockpitClearOverride,
  cockpitDismissAlert,
  cockpitGetSnapshot,
  cockpitPauseAgent,
  cockpitQuickSwitch,
  cockpitResumeAgent,
  cockpitSelectPlan,
  type CapsuleMode,
} from "../components/cockpit/cockpitApi";
import type {
  CockpitAlertDto,
  CockpitHealthLevel,
  CockpitSnapshot,
} from "../types/qwitch";

const HEALTH_DOT_CLASS: Record<CockpitHealthLevel, string> = {
  idle: "bg-zinc-400 dark:bg-zinc-500",
  ok: "bg-emerald-500",
  warn: "bg-amber-500",
  critical: "bg-rose-500",
  error: "bg-red-600",
};

function formatShortTime(iso?: string | null): string | null {
  if (!iso) return null;
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return null;
  return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

export interface CapsuleWindowProps {
  initialSnapshot?: CockpitSnapshot | null;
  initialMode?: CapsuleMode;
  initialExcludeCapture?: boolean;
  previewMode?: boolean;
  onModeChange?: (mode: CapsuleMode) => void;
  onOpenMainPreview?: (target?: { nav?: string; agentId?: string }) => void;
}

export function CapsuleWindow({
  initialSnapshot,
  initialMode = "collapsed",
  initialExcludeCapture = false,
  previewMode = false,
  onModeChange,
  onOpenMainPreview,
}: CapsuleWindowProps) {
  const { t } = useI18n();
  const [snapshot, setSnapshot] = useState<CockpitSnapshot | null>(initialSnapshot ?? null);
  const [mode, setMode] = useState<CapsuleMode>(initialMode);
  const [excludeCapture, setExcludeCapture] = useState<boolean>(initialExcludeCapture);
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const dragStartRef = useRef<{ x: number; y: number; startedDrag: boolean } | null>(null);
  const hoverTimerRef = useRef<number | null>(null);
  const expandedHeaderRef = useRef<HTMLDivElement | null>(null);
  const expandedErrorRef = useRef<HTMLDivElement | null>(null);
  const expandedBodyRef = useRef<HTMLDivElement | null>(null);
  const lastRequestedHeightRef = useRef<number>(360);
  const isTauri =
    !previewMode && typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

  useEffect(() => {
    return () => {
      if (hoverTimerRef.current !== null) {
        window.clearTimeout(hoverTimerRef.current);
        hoverTimerRef.current = null;
      }
    };
  }, []);

  useEffect(() => {
    setExcludeCapture(initialExcludeCapture);
  }, [initialExcludeCapture]);

  useEffect(() => {
    if (initialSnapshot !== undefined) {
      setSnapshot(initialSnapshot);
      return;
    }
    if (!isTauri) {
      void cockpitGetSnapshot()
        .then((snap) => setSnapshot(snap))
        .catch(() => {});
      return;
    }

    let disposed = false;
    void cockpitGetSnapshot()
      .then((snap) => {
        if (!disposed) setSnapshot(snap);
      })
      .catch((err) => {
        if (!disposed) setErrorMsg(localizeBackendError(String(err)));
      });

    let unlistenSnap: (() => void) | undefined;
    let unlistenAlert: (() => void) | undefined;
    let unlistenMode: (() => void) | undefined;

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

    void listen<CapsuleMode>("capsule://mode", (event) => {
      if (!disposed) setMode(event.payload);
    }).then((fn) => {
      if (disposed) fn();
      else unlistenMode = fn;
    });

    return () => {
      disposed = true;
      unlistenSnap?.();
      unlistenAlert?.();
      unlistenMode?.();
    };
  }, [initialSnapshot, isTauri]);

  const applyMode = useCallback(
    async (nextMode: CapsuleMode, expandedHeight?: number) => {
      setMode(nextMode);
      onModeChange?.(nextMode);
      if (!isTauri) return;
      try {
        await capsuleSetMode(nextMode, expandedHeight);
      } catch (err) {
        setErrorMsg(localizeBackendError(String(err)));
      }
    },
    [isTauri, onModeChange]
  );

  useEffect(() => {
    if (mode !== "expanded") return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        void applyMode("collapsed");
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [applyMode, mode]);

  useEffect(() => {
    if (mode !== "expanded" || !isTauri) return;
    const headerEl = expandedHeaderRef.current;
    const errorEl = expandedErrorRef.current;
    const bodyEl = expandedBodyRef.current;
    if (!bodyEl) return;

    const timer = window.setTimeout(() => {
      const headerH = headerEl?.offsetHeight ?? 40;
      const errorH = errorEl?.offsetHeight ?? 0;
      const bodyH = bodyEl.scrollHeight;
      // p-1.5 outer padding = 12px + 2px border safety
      const desiredH = Math.max(220, Math.min(440, Math.ceil(headerH + errorH + bodyH + 14)));
      if (Math.abs(desiredH - lastRequestedHeightRef.current) > 12) {
        lastRequestedHeightRef.current = desiredH;
        void capsuleSetMode("expanded", desiredH).catch(() => {});
      }
    }, 80);

    return () => window.clearTimeout(timer);
  }, [mode, isTauri, snapshot, errorMsg]);

  const runSnapshotAction = useCallback(
    async (key: string, fn: () => Promise<CockpitSnapshot>) => {
      setBusyKey(key);
      setErrorMsg(null);
      try {
        const next = await fn();
        setSnapshot(next);
      } catch (err) {
        setErrorMsg(localizeBackendError(String(err)));
      } finally {
        setBusyKey(null);
      }
    },
    []
  );

  const handleOpenMain = useCallback(
    async (target?: { nav?: string; agentId?: string }) => {
      if (onOpenMainPreview) {
        onOpenMainPreview(target);
        return;
      }
      try {
        await capsuleOpenMainTarget(target);
      } catch (err) {
        setErrorMsg(localizeBackendError(String(err)));
      }
    },
    [onOpenMainPreview]
  );

  const handleToggleCapture = useCallback(async () => {
    const next = !excludeCapture;
    setExcludeCapture(next);
    setErrorMsg(null);
    try {
      await capsuleSetExcludeCapture(next);
    } catch (err) {
      setExcludeCapture(!next);
      setErrorMsg(localizeBackendError(String(err)));
    }
  }, [excludeCapture]);

  const handlePillPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if ((e.target as HTMLElement).closest("button")) return;
    dragStartRef.current = { x: e.screenX, y: e.screenY, startedDrag: false };
  };

  const handlePillPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const start = dragStartRef.current;
    if (!start || start.startedDrag || !isTauri) return;
    const dx = Math.abs(e.screenX - start.x);
    const dy = Math.abs(e.screenY - start.y);
    if (dx > 4 || dy > 4) {
      start.startedDrag = true;
      void import("@tauri-apps/api/window")
        .then(({ getCurrentWindow }) => getCurrentWindow().startDragging())
        .catch(() => {});
    }
  };

  const handlePillPointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    if ((e.target as HTMLElement).closest("button")) {
      dragStartRef.current = null;
      return;
    }
    const start = dragStartRef.current;
    dragStartRef.current = null;
    if (start && !start.startedDrag) {
      void applyMode("expanded", 360);
    }
  };

  const healthLevel: CockpitHealthLevel = snapshot?.healthLevel ?? "idle";
  const dotClass = HEALTH_DOT_CLASS[healthLevel];
  const hasInFlight = (snapshot?.inFlightRequests.length ?? 0) > 0;
  const bottleneck = snapshot?.bottleneck ?? null;
  const resetShort = formatShortTime(bottleneck?.resetAt);
  const fetchedShort = formatShortTime(bottleneck?.fetchedAt);

  if (mode === "docked_left" || mode === "docked_right") {
    const isLeft = mode === "docked_left";
    return (
      <div className="flex h-screen w-screen items-center justify-center bg-transparent p-0.5">
        <button
          type="button"
          onMouseEnter={() => {
            if (hoverTimerRef.current !== null) {
              window.clearTimeout(hoverTimerRef.current);
            }
            hoverTimerRef.current = window.setTimeout(() => {
              hoverTimerRef.current = null;
              void applyMode("collapsed");
            }, 250);
          }}
          onMouseLeave={() => {
            if (hoverTimerRef.current !== null) {
              window.clearTimeout(hoverTimerRef.current);
              hoverTimerRef.current = null;
            }
          }}
          onClick={() => {
            if (hoverTimerRef.current !== null) {
              window.clearTimeout(hoverTimerRef.current);
              hoverTimerRef.current = null;
            }
            void applyMode("collapsed");
          }}
          aria-label={t("cockpit.capsule.restoreAria")}
          title={t("cockpit.capsule.restoreAria")}
          className={`capsule-surface flex h-[56px] w-[12px] cursor-pointer items-center justify-center transition-opacity hover:opacity-100 ${
            isLeft ? "rounded-r-full rounded-l-sm" : "rounded-l-full rounded-r-sm"
          } opacity-90`}
        >
          <span
            className={`h-6 w-1 rounded-full ${dotClass} ${hasInFlight ? "animate-pulse" : ""}`}
          />
        </button>
      </div>
    );
  }

  if (mode === "collapsed") {
    return (
      <div className="flex h-screen w-screen items-center justify-center bg-transparent p-1">
        <div
          role="button"
          tabIndex={0}
          aria-label={t("cockpit.capsule.expandAria")}
          onPointerDown={handlePillPointerDown}
          onPointerMove={handlePillPointerMove}
          onPointerUp={handlePillPointerUp}
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              void applyMode("expanded", 360);
            }
          }}
          className="capsule-surface flex h-[36px] w-full cursor-pointer select-none items-center gap-2 rounded-full px-3 text-xs text-zinc-900 dark:text-zinc-100"
        >
          <span
            className={`h-2.5 w-2.5 shrink-0 rounded-full ${dotClass} ${
              hasInFlight ? "animate-pulse" : ""
            }`}
            aria-hidden="true"
          />
          <div className="flex min-w-0 flex-1 items-center gap-1.5">
            {bottleneck ? (
              <>
                <span className="truncate font-medium">{bottleneck.accountLabel}</span>
                <span className="shrink-0 font-mono text-[11px] font-semibold text-zinc-700 dark:text-zinc-200">
                  {bottleneck.quotaText}
                </span>
                {resetShort && (
                  <span className="shrink-0 text-[10px] text-zinc-500 dark:text-zinc-400">
                    {resetShort}
                  </span>
                )}
              </>
            ) : (
              <span className="truncate text-zinc-500 dark:text-zinc-400">
                {t("cockpit.capsule.idle")}
              </span>
            )}
          </div>
          <button
            type="button"
            aria-label={t("cockpit.capsule.dockRightAria")}
            title={t("cockpit.capsule.dockRightAria")}
            onClick={(e) => {
              e.stopPropagation();
              void applyMode("docked_right");
            }}
            className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full text-zinc-500 transition-colors hover:bg-zinc-200/70 hover:text-zinc-800 dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
          >
            <PanelRightClose className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>
      </div>
    );
  }

  return (
    <div className="h-screen w-screen bg-transparent p-1.5">
      <div className="capsule-surface flex h-full w-full flex-col overflow-hidden rounded-2xl text-xs text-zinc-900 dark:text-zinc-100">
        {/* Header */}
        <div
          ref={expandedHeaderRef}
          className="flex shrink-0 items-center justify-between gap-1.5 border-b border-zinc-200/80 px-3 py-2 dark:border-zinc-800"
        >
          <div className="flex min-w-0 flex-1 items-center gap-1.5">
            <span
              className={`h-2 w-2 shrink-0 rounded-full ${dotClass} ${
                hasInFlight ? "animate-pulse" : ""
              }`}
              aria-hidden="true"
            />
            {snapshot && snapshot.availablePlans.length > 0 ? (
              <select
                aria-label={t("cockpit.capsule.planAria")}
                value={snapshot.selectedPoolId ?? ""}
                onChange={(e) =>
                  void runSnapshotAction("select-plan", () =>
                    cockpitSelectPlan(e.target.value || null)
                  )
                }
                className="min-w-0 flex-1 truncate rounded-md border border-zinc-200 bg-zinc-50 px-1.5 py-0.5 text-[11px] font-medium text-zinc-800 dark:border-zinc-700 dark:bg-zinc-800 dark:text-zinc-100"
              >
                <option value="">{t("cockpit.capsule.allPlans")}</option>
                {snapshot.availablePlans.map((p) => (
                  <option key={p.poolId} value={p.poolId}>
                    {p.poolName}
                  </option>
                ))}
              </select>
            ) : (
              <span className="truncate font-semibold">{t("cockpit.capsule.title")}</span>
            )}
          </div>

          <div className="flex shrink-0 items-center gap-0.5">
            <button
              type="button"
              aria-pressed={excludeCapture}
              aria-label={
                excludeCapture
                  ? t("cockpit.capsule.captureProtectOn")
                  : t("cockpit.capsule.captureProtectOff")
              }
              title={
                excludeCapture
                  ? t("cockpit.capsule.captureProtectOn")
                  : t("cockpit.capsule.captureProtectOff")
              }
              onClick={() => void handleToggleCapture()}
              className={`flex h-6 w-6 items-center justify-center rounded-md transition-colors ${
                excludeCapture
                  ? "bg-brand-500/15 text-brand-600 dark:text-brand-300"
                  : "text-zinc-500 hover:bg-zinc-200/70 hover:text-zinc-800 dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
              }`}
            >
              {excludeCapture ? (
                <EyeOff className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <Eye className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </button>
            <button
              type="button"
              aria-label={t("cockpit.capsule.hideTitle")}
              title={t("cockpit.capsule.hideTitle")}
              onClick={() => {
                if (isTauri) {
                  void capsuleHide().catch(() => {});
                } else {
                  void applyMode("collapsed");
                }
              }}
              className="flex h-6 w-6 items-center justify-center rounded-md text-zinc-500 transition-colors hover:bg-zinc-200/70 hover:text-zinc-800 dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
            >
              <MonitorOff className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
            <button
              type="button"
              aria-label={t("cockpit.capsule.openMainTitle")}
              title={t("cockpit.capsule.openMainTitle")}
              onClick={() => void handleOpenMain()}
              className="flex h-6 w-6 items-center justify-center rounded-md text-zinc-500 transition-colors hover:bg-zinc-200/70 hover:text-zinc-800 dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
            >
              <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
            <button
              type="button"
              aria-label={t("cockpit.capsule.collapseAria")}
              title={t("cockpit.capsule.collapseAria")}
              onClick={() => void applyMode("collapsed")}
              className="flex h-6 w-6 items-center justify-center rounded-md text-zinc-500 transition-colors hover:bg-zinc-200/70 hover:text-zinc-800 dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
            >
              <Minimize2 className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          </div>
        </div>

        {/* Inline error feedback */}
        {errorMsg && (
          <div
            ref={expandedErrorRef}
            role="alert"
            className="flex shrink-0 items-center justify-between gap-2 border-b border-rose-200 bg-rose-50 px-3 py-1.5 text-[11px] text-rose-700 dark:border-rose-900/50 dark:bg-rose-950/60 dark:text-rose-200"
          >
            <span className="truncate">{errorMsg}</span>
            <button
              type="button"
              aria-label={t("cockpit.capsule.dismissError")}
              onClick={() => setErrorMsg(null)}
              className="shrink-0 rounded p-0.5 hover:bg-rose-200/60 dark:hover:bg-rose-900"
            >
              <X className="h-3 w-3" aria-hidden="true" />
            </button>
          </div>
        )}

        {/* Body */}
        <div
          ref={expandedBodyRef}
          className="min-h-0 flex-1 space-y-2.5 overflow-y-auto px-3 py-2.5"
        >
          {/* Active alerts */}
          {snapshot && snapshot.activeAlerts.length > 0 && (
            <div className="space-y-1.5">
              {snapshot.activeAlerts.slice(0, 2).map((alert) => {
                const text =
                  alert.kind === "recovery"
                    ? alert.recoveryReason === "window_elapsed"
                      ? t("cockpit.banner.alertRecoveryWindow", {
                          account: alert.previousAccountLabel || alert.accountLabel,
                          model: alert.modelId || "",
                        })
                      : t("cockpit.banner.alertRecovery", {
                          account: alert.previousAccountLabel || alert.accountLabel,
                          model: alert.modelId || "",
                        })
                    : alert.kind === "upstream_error"
                      ? t("cockpit.banner.alertUpstreamError", { account: alert.accountLabel })
                      : t("cockpit.banner.alertLowQuota", {
                          account: alert.accountLabel,
                          bucket: alert.bucketLabel ? ` [${alert.bucketLabel}]` : "",
                          quota: alert.quotaText,
                        });
                return (
                  <div
                    key={alert.id}
                    className="flex items-start justify-between gap-2 rounded-lg border border-amber-200 bg-amber-50 px-2.5 py-1.5 text-[11px] text-amber-900 dark:border-amber-900/50 dark:bg-amber-950/40 dark:text-amber-100"
                  >
                    <span className="flex min-w-0 items-start gap-1.5">
                      <AlertTriangle className="mt-0.5 h-3 w-3 shrink-0" aria-hidden="true" />
                      <span className="min-w-0 leading-snug">{text}</span>
                    </span>
                    <button
                      type="button"
                      aria-label={t("cockpit.banner.dismiss")}
                      disabled={busyKey === `dismiss:${alert.id}`}
                      onClick={() =>
                        void runSnapshotAction(`dismiss:${alert.id}`, () =>
                          cockpitDismissAlert(alert.id)
                        )
                      }
                      className="shrink-0 rounded p-0.5 hover:bg-amber-200/70 dark:hover:bg-amber-900/60"
                    >
                      <X className="h-3 w-3" aria-hidden="true" />
                    </button>
                  </div>
                );
              })}
            </div>
          )}

          {/* Paused agents */}
          {snapshot && snapshot.pausedAgents.length > 0 && (
            <div className="space-y-1">
              <div className="text-[10px] font-semibold uppercase tracking-wide text-zinc-500 dark:text-zinc-400">
                {t("cockpit.capsule.pausedTitle")}
              </div>
              <div className="flex flex-wrap gap-1.5">
                {snapshot.pausedAgents.map((agentId) => (
                  <button
                    key={agentId}
                    type="button"
                    disabled={busyKey === `resume:${agentId}`}
                    onClick={() =>
                      void runSnapshotAction(`resume:${agentId}`, () =>
                        cockpitResumeAgent(agentId)
                      )
                    }
                    className="inline-flex items-center gap-1 rounded-full border border-rose-300 bg-rose-50 px-2 py-0.5 text-[11px] font-medium text-rose-700 hover:bg-rose-100 dark:border-rose-800 dark:bg-rose-950/60 dark:text-rose-200 dark:hover:bg-rose-900/60"
                  >
                    <Play className="h-2.5 w-2.5" aria-hidden="true" />
                    <span>{agentId}</span>
                    <span className="opacity-80">{t("cockpit.banner.resume")}</span>
                  </button>
                ))}
              </div>
            </div>
          )}

          {/* In-flight requests */}
          {snapshot && snapshot.inFlightRequests.length > 0 && (
            <div className="space-y-1">
              <div className="text-[10px] font-semibold uppercase tracking-wide text-zinc-500 dark:text-zinc-400">
                {t("cockpit.capsule.inFlightTitle", {
                  count: snapshot.inFlightRequests.length,
                })}
              </div>
              <div className="space-y-1">
                {snapshot.inFlightRequests.map((req) => (
                  <div
                    key={req.requestId}
                    className="flex items-center justify-between gap-2 rounded-lg border border-zinc-200/80 bg-zinc-50 px-2 py-1.5 dark:border-zinc-800 dark:bg-zinc-900/70"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="truncate font-medium">
                        {req.agentId} · {req.model}
                      </div>
                      <div className="truncate text-[10px] text-zinc-500 dark:text-zinc-400">
                        {req.accountLabel}
                      </div>
                    </div>
                    <button
                      type="button"
                      disabled={busyKey === `pause:${req.agentId}`}
                      onClick={() =>
                        void runSnapshotAction(`pause:${req.agentId}`, () =>
                          cockpitPauseAgent(req.agentId)
                        )
                      }
                      className="inline-flex shrink-0 items-center gap-1 rounded-md border border-zinc-200 bg-white px-2 py-1 text-[11px] font-medium text-zinc-700 hover:bg-zinc-100 dark:border-zinc-700 dark:bg-zinc-800 dark:text-zinc-200 dark:hover:bg-zinc-700"
                    >
                      <PauseCircle className="h-3 w-3" aria-hidden="true" />
                      {t("cockpit.capsule.pauseAgent")}
                    </button>
                  </div>
                ))}
              </div>
            </div>
          )}

          {/* Active manual overrides */}
          {snapshot && snapshot.activeOverrides.length > 0 && (
            <div className="space-y-1">
              <div className="text-[10px] font-semibold uppercase tracking-wide text-zinc-500 dark:text-zinc-400">
                {t("cockpit.capsule.overridesTitle")}
              </div>
              <div className="space-y-1">
                {snapshot.activeOverrides.map((ov) => {
                  const key = `clear:${ov.poolId}:${ov.modelId}`;
                  return (
                    <div
                      key={`${ov.poolId}:${ov.modelId}`}
                      className="flex items-center justify-between gap-2 rounded-lg border border-sky-200 bg-sky-50 px-2 py-1.5 text-[11px] text-sky-900 dark:border-sky-900/50 dark:bg-sky-950/40 dark:text-sky-100"
                    >
                      <div className="min-w-0 flex-1">
                        <div className="truncate font-medium">
                          {t("cockpit.banner.overrideLabel", {
                            model: ov.modelId,
                            pinned: ov.pinnedAccountLabel,
                          })}
                        </div>
                        {ov.previousRecovered ? (
                          <div className="truncate text-[10px] text-emerald-700 dark:text-emerald-300">
                            {t("cockpit.banner.overrideRecovered", {
                              previous: ov.previousAccountLabel,
                            })}
                          </div>
                        ) : !ov.effective ? (
                          <div className="truncate text-[10px] text-amber-700 dark:text-amber-300">
                            {t("cockpit.banner.overrideIneffective")}
                          </div>
                        ) : null}
                      </div>
                      <button
                        type="button"
                        disabled={busyKey === key}
                        onClick={() =>
                          void runSnapshotAction(key, () =>
                            cockpitClearOverride({
                              poolId: ov.poolId,
                              modelId: ov.modelId,
                            })
                          )
                        }
                        className="inline-flex shrink-0 items-center gap-1 rounded-md border border-sky-300 bg-white px-2 py-1 text-[11px] font-medium text-sky-800 hover:bg-sky-100 dark:border-sky-700 dark:bg-zinc-900 dark:text-sky-200"
                      >
                        <RotateCcw className="h-3 w-3" aria-hidden="true" />
                        {t("cockpit.banner.switchBack", {
                          previous: ov.previousAccountLabel,
                        })}
                      </button>
                    </div>
                  );
                })}
              </div>
            </div>
          )}

          {/* Bottleneck account + same-model alternatives */}
          <div className="space-y-1.5">
            <div className="text-[10px] font-semibold uppercase tracking-wide text-zinc-500 dark:text-zinc-400">
              {t("cockpit.capsule.bottleneckTitle")}
            </div>
            {bottleneck ? (
              <div className="space-y-2 rounded-lg border border-zinc-200/80 bg-zinc-50 p-2.5 dark:border-zinc-800 dark:bg-zinc-900/70">
                <div className="flex items-start justify-between gap-2">
                  <div className="min-w-0 flex-1">
                    <div className="truncate font-semibold">{bottleneck.accountLabel}</div>
                    {bottleneck.bucketLabel && (
                      <div className="truncate text-[10px] text-zinc-500 dark:text-zinc-400">
                        {bottleneck.bucketLabel}
                      </div>
                    )}
                  </div>
                  <span className="shrink-0 font-mono text-xs font-semibold">
                    {bottleneck.quotaText}
                  </span>
                </div>
                {bottleneck.consecutiveFailures > 0 && (
                  <div className="text-[10px] font-medium text-rose-600 dark:text-rose-400">
                    {t("cockpit.capsule.failuresCount", {
                      count: bottleneck.consecutiveFailures,
                    })}
                  </div>
                )}
                {(fetchedShort || resetShort) && (
                  <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[10px] text-zinc-500 dark:text-zinc-400">
                    {fetchedShort && (
                      <span>{t("cockpit.banner.fetchedAt", { time: fetchedShort })}</span>
                    )}
                    {resetShort && (
                      <span>{t("cockpit.banner.resetAt", { time: resetShort })}</span>
                    )}
                  </div>
                )}
                {bottleneck.poolId &&
                  bottleneck.modelId &&
                  bottleneck.sameModelAlternatives.length > 0 && (
                    <div className="space-y-1 border-t border-zinc-200/70 pt-1.5 dark:border-zinc-800">
                      <div className="text-[10px] text-zinc-500 dark:text-zinc-400">
                        {t("cockpit.capsule.alternativesTitle")}
                      </div>
                      <div className="flex flex-wrap gap-1">
                        {bottleneck.sameModelAlternatives.map((alt) => {
                          const key = `switch:${bottleneck.poolId}:${bottleneck.modelId}:${alt.accountId}`;
                          return (
                            <button
                              key={alt.accountId}
                              type="button"
                              disabled={busyKey === key}
                              onClick={() =>
                                void runSnapshotAction(key, () =>
                                  cockpitQuickSwitch({
                                    poolId: bottleneck.poolId!,
                                    modelId: bottleneck.modelId!,
                                    targetAccountId: alt.accountId,
                                    previousAccountId: bottleneck.accountId,
                                  })
                                )
                              }
                              className="inline-flex items-center gap-1 rounded-md border border-zinc-200 bg-white px-2 py-0.5 text-[11px] font-medium text-zinc-800 hover:bg-zinc-100 dark:border-zinc-700 dark:bg-zinc-800 dark:text-zinc-100 dark:hover:bg-zinc-700"
                            >
                              <ArrowLeftRight className="h-2.5 w-2.5" aria-hidden="true" />
                              <span>{t("cockpit.banner.switchTo", { account: alt.label })}</span>
                              <span className="font-mono text-[10px] text-zinc-500 dark:text-zinc-400">
                                {alt.quotaText}
                              </span>
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  )}
              </div>
            ) : (
              <div className="rounded-lg border border-dashed border-zinc-200 px-2.5 py-2 text-[11px] text-zinc-500 dark:border-zinc-800 dark:text-zinc-400">
                {t("cockpit.capsule.noBottleneck")}
              </div>
            )}
          </div>

          {/* Mini accounts list */}
          {snapshot && snapshot.miniAccounts.length > 0 && (
            <div className="space-y-1">
              <div className="text-[10px] font-semibold uppercase tracking-wide text-zinc-500 dark:text-zinc-400">
                {t("cockpit.capsule.accountsTitle")}
              </div>
              <div className="space-y-1">
                {snapshot.miniAccounts.map((acc) => {
                  const showBar = acc.hasTotal && acc.remainingPercent !== null;
                  const pct = showBar ? Math.max(0, Math.min(100, acc.remainingPercent!)) : 0;
                  const barColor =
                    pct <= 15
                      ? "bg-rose-500"
                      : pct <= 35
                        ? "bg-amber-500"
                        : "bg-emerald-500";
                  return (
                    <div
                      key={acc.accountId}
                      className="rounded-lg border border-zinc-200/70 bg-white px-2.5 py-1.5 dark:border-zinc-800 dark:bg-zinc-900"
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="truncate font-medium">{acc.label}</span>
                        <div className="flex shrink-0 items-center gap-1.5">
                          {acc.claimStatus === "available" && (
                            <button
                              type="button"
                              onClick={() => void handleOpenMain({ nav: "accounts" })}
                              className="inline-flex items-center gap-0.5 rounded-full bg-amber-100 px-1.5 py-0.5 text-[10px] font-medium text-amber-800 hover:bg-amber-200 dark:bg-amber-900/50 dark:text-amber-200 dark:hover:bg-amber-900"
                            >
                              <Sparkles className="h-2.5 w-2.5" aria-hidden="true" />
                              {t("cockpit.capsule.claimable")}
                            </button>
                          )}
                          <span className="font-mono text-[11px] text-zinc-600 dark:text-zinc-300">
                            {acc.quotaText}
                          </span>
                        </div>
                      </div>
                      {showBar && (
                        <div
                          role="progressbar"
                          aria-valuenow={pct}
                          aria-valuemin={0}
                          aria-valuemax={100}
                          className="mt-1 h-1 w-full overflow-hidden rounded-full bg-zinc-200 dark:bg-zinc-800"
                        >
                          <div
                            className={`h-full rounded-full ${barColor}`}
                            style={{ width: `${pct}%` }}
                          />
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
