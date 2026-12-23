import { useEffect, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import {
  ArrowRight,
  CheckCircle2,
  ChevronRight,
  Compass,
  KeyRound,
  Link2,
  Loader2,
  PanelRightOpen,
  Play,
  Route,
  X,
} from "lucide-react";
import { useI18n } from "../../i18n";
import { Tooltip } from "../ui/Tooltip";

export interface QuickstartChecklistProps {
  hasAccounts: boolean;
  hasBoundAgents: boolean;
  detectedAgentCount: number;
  gatewayRunning: boolean;
  gatewayAddr: string;
  gatewayBusy: boolean;
  capsuleEnabled: boolean;
  capsuleBusy?: boolean;
  sidebarCollapsed?: boolean;
  defaultOpen?: boolean;
  /** 递增触发值：每次变化且 > 0 时强制打开弹窗（兼容已挂载状态重开） */
  openTrigger?: number;
  onAddAccount: () => void;
  onOpenAgents: () => void;
  onStartGateway: () => void;
  onEnableCapsule: () => void;
  onOpenRouting: () => void;
  onDismiss: () => void;
}

interface QuickstartStepItem {
  id: string;
  done: boolean;
  icon: ReactNode;
  title: string;
  desc: string;
  actionLabel: string;
  busy?: boolean;
  onAction: () => void;
}

/** 左侧栏迷你进度卡 + 居中聚焦弹窗的新用户 4 步上手清单（主工作区零空间占用）。 */
export function QuickstartChecklist({
  hasAccounts,
  hasBoundAgents,
  detectedAgentCount,
  gatewayRunning,
  gatewayAddr,
  gatewayBusy,
  capsuleEnabled,
  capsuleBusy = false,
  sidebarCollapsed = false,
  defaultOpen = false,
  openTrigger = 0,
  onAddAccount,
  onOpenAgents,
  onStartGateway,
  onEnableCapsule,
  onOpenRouting,
  onDismiss,
}: QuickstartChecklistProps) {
  const { t } = useI18n();
  const [open, setOpen] = useState(defaultOpen);

  useEffect(() => {
    if (openTrigger > 0) setOpen(true);
  }, [openTrigger]);

  const steps: QuickstartStepItem[] = [
    {
      id: "account",
      done: hasAccounts,
      icon: <KeyRound className="h-3.5 w-3.5" aria-hidden="true" />,
      title: t("onboarding.quickstart.stepAccountTitle"),
      desc: hasAccounts
        ? t("onboarding.quickstart.stepAccountDone")
        : t("onboarding.quickstart.stepAccountDesc"),
      actionLabel: t("onboarding.quickstart.stepAccountAction"),
      onAction: onAddAccount,
    },
    {
      id: "agent",
      done: hasBoundAgents,
      icon: <Link2 className="h-3.5 w-3.5" aria-hidden="true" />,
      title: t("onboarding.quickstart.stepAgentTitle"),
      desc: hasBoundAgents
        ? t("onboarding.quickstart.stepAgentDone")
        : detectedAgentCount > 0
          ? t("onboarding.quickstart.stepAgentDescDetected", { count: detectedAgentCount })
          : t("onboarding.quickstart.stepAgentDesc"),
      actionLabel: t("onboarding.quickstart.stepAgentAction"),
      onAction: onOpenAgents,
    },
    {
      id: "gateway",
      done: gatewayRunning,
      icon: <Play className="h-3.5 w-3.5" aria-hidden="true" />,
      title: t("onboarding.quickstart.stepGatewayTitle"),
      desc: gatewayRunning
        ? t("onboarding.quickstart.stepGatewayDone", { addr: gatewayAddr })
        : t("onboarding.quickstart.stepGatewayDesc"),
      actionLabel: t("onboarding.quickstart.stepGatewayAction"),
      busy: gatewayBusy,
      onAction: onStartGateway,
    },
    {
      id: "cockpit",
      done: capsuleEnabled,
      icon: <PanelRightOpen className="h-3.5 w-3.5" aria-hidden="true" />,
      title: t("onboarding.quickstart.stepCockpitTitle"),
      desc: capsuleEnabled
        ? t("onboarding.quickstart.stepCockpitDone")
        : t("onboarding.quickstart.stepCockpitDesc"),
      actionLabel: t("onboarding.quickstart.stepCockpitAction"),
      busy: capsuleBusy,
      onAction: onEnableCapsule,
    },
  ];

  const completedCount = steps.filter((s) => s.done).length;
  const totalCount = steps.length;
  const allDone = completedCount === totalCount;
  const progressRatio = totalCount > 0 ? completedCount / totalCount : 0;
  const nextStep = steps.find((s) => !s.done) ?? null;

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setOpen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  const progressText = t("onboarding.quickstart.progress", {
    done: completedCount,
    total: totalCount,
  });
  const cardTitle = allDone
    ? t("onboarding.quickstart.allDoneTitle")
    : t("onboarding.quickstart.title");

  const runAndClose = (fn: () => void) => {
    setOpen(false);
    fn();
  };

  const modalNode =
    open && typeof document !== "undefined"
      ? createPortal(
          <div
            data-testid="quickstart-backdrop"
            onClick={(e) => {
              if (e.target === e.currentTarget) setOpen(false);
            }}
            className="fixed inset-0 z-[60] flex items-center justify-center bg-zinc-950/35 p-4 dark:bg-black/50"
          >
            <div
              role="dialog"
              aria-modal="true"
              aria-label={t("onboarding.quickstart.title")}
              className="surface-card shadow-float capsule-tab-panel-in flex max-h-[calc(100vh-2rem)] w-full max-w-[440px] flex-col overflow-hidden rounded-2xl"
            >
              <div className="flex items-start justify-between gap-3 border-b border-zinc-200/70 px-5 py-4 dark:border-white/[0.06]">
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-2">
                    <span className="truncate text-sm font-semibold text-zinc-900 dark:text-zinc-100">
                      {cardTitle}
                    </span>
                    <span className="badge badge-neutral shrink-0 font-mono tabular-nums">
                      {progressText}
                    </span>
                  </div>
                  <p className="mt-1 text-xs leading-relaxed text-zinc-500 dark:text-zinc-400">
                    {allDone
                      ? t("onboarding.quickstart.allDoneDesc")
                      : t("onboarding.quickstart.subtitle")}
                  </p>
                </div>
                <button
                  type="button"
                  aria-label={t("onboarding.quickstart.collapseAria")}
                  onClick={() => setOpen(false)}
                  className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-zinc-500 transition-colors hover:bg-zinc-100 hover:text-zinc-800 dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
                >
                  <X className="h-4 w-4" aria-hidden="true" />
                </button>
              </div>

              <div className="min-h-0 flex-1 space-y-2 overflow-y-auto p-4">
                {steps.map((step) => (
                  <div
                    key={step.id}
                    data-testid={`quickstart-step-${step.id}`}
                    data-done={step.done ? "true" : "false"}
                    className={`flex items-center justify-between gap-3 rounded-xl border px-3.5 py-2.5 transition-colors ${
                      step.done
                        ? "border-emerald-200/70 bg-emerald-50/40 dark:border-emerald-900/40 dark:bg-emerald-950/20"
                        : "border-zinc-200/80 bg-zinc-50/60 dark:border-white/[0.07] dark:bg-white/[0.02]"
                    }`}
                  >
                    <div className="flex min-w-0 flex-1 items-start gap-2.5">
                      <span
                        className={`mt-0.5 flex h-5 w-5 shrink-0 items-center justify-center rounded-full ${
                          step.done
                            ? "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400"
                            : "bg-zinc-200/70 text-zinc-600 dark:bg-zinc-800 dark:text-zinc-300"
                        }`}
                      >
                        {step.done ? (
                          <CheckCircle2 className="h-3.5 w-3.5" aria-hidden="true" />
                        ) : (
                          step.icon
                        )}
                      </span>
                      <div className="min-w-0 flex-1">
                        <div
                          className={`truncate text-xs font-medium ${
                            step.done
                              ? "text-zinc-500 line-through decoration-zinc-300 dark:text-zinc-400 dark:decoration-zinc-600"
                              : "text-zinc-900 dark:text-zinc-100"
                          }`}
                        >
                          {step.title}
                        </div>
                        <p className="mt-0.5 line-clamp-2 text-[11px] leading-snug text-zinc-500 dark:text-zinc-400">
                          {step.desc}
                        </p>
                      </div>
                    </div>
                    {!step.done && (
                      <button
                        type="button"
                        disabled={step.busy}
                        onClick={() => runAndClose(step.onAction)}
                        className="btn btn-sm btn-secondary shrink-0 gap-1 whitespace-nowrap text-[11px]"
                      >
                        {step.busy ? (
                          <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                        ) : null}
                        {step.actionLabel}
                      </button>
                    )}
                  </div>
                ))}
              </div>

              <div className="flex items-center justify-between gap-2 border-t border-zinc-200/70 px-5 py-3 dark:border-white/[0.06]">
                <button
                  type="button"
                  aria-label={t("onboarding.quickstart.dismissAria")}
                  onClick={() => runAndClose(onDismiss)}
                  className="text-xs font-medium text-zinc-500 transition-colors hover:text-zinc-800 dark:text-zinc-400 dark:hover:text-zinc-200"
                >
                  {t("onboarding.quickstart.dismissAria")}
                </button>
                {allDone && (
                  <div className="flex shrink-0 items-center gap-2">
                    <button
                      type="button"
                      onClick={() => runAndClose(onOpenRouting)}
                      className="btn btn-sm btn-secondary gap-1 text-[11px]"
                    >
                      <Route className="h-3 w-3" aria-hidden="true" />
                      {t("onboarding.quickstart.viewRoutingAction")}
                    </button>
                    <button
                      type="button"
                      onClick={() => runAndClose(onDismiss)}
                      className="btn btn-sm btn-primary gap-1 text-[11px]"
                    >
                      {t("onboarding.quickstart.finishAction")}
                      <ArrowRight className="h-3 w-3" aria-hidden="true" />
                    </button>
                  </div>
                )}
              </div>
            </div>
          </div>,
          document.body
        )
      : null;

  if (sidebarCollapsed) {
    return (
      <div className="shrink-0 pt-2">
        <Tooltip
          side="right"
          content={cardTitle}
          subtitle={progressText}
          statusDotClass={allDone ? "bg-emerald-500" : "bg-brand-500"}
        >
          <button
            type="button"
            aria-expanded={open}
            aria-label={t("onboarding.quickstart.title")}
            onClick={() => setOpen((prev) => !prev)}
            className={`nav-item nav-item-rail ${open ? "nav-item-active" : ""}`}
          >
            {allDone ? (
              <CheckCircle2
                className="h-4 w-4 shrink-0 text-emerald-600 dark:text-emerald-400"
                aria-hidden="true"
              />
            ) : (
              <Compass
                className="h-4 w-4 shrink-0 text-brand-600 dark:text-brand-400"
                aria-hidden="true"
              />
            )}
            {!allDone && (
              <span
                aria-hidden="true"
                className="absolute right-1.5 top-1.5 h-1.5 w-1.5 rounded-full bg-brand-500"
              />
            )}
          </button>
        </Tooltip>
        {modalNode}
      </div>
    );
  }

  return (
    <div className="shrink-0 pt-2.5">
      <button
        type="button"
        aria-expanded={open}
        aria-label={t("onboarding.quickstart.title")}
        onClick={() => setOpen((prev) => !prev)}
        className={`surface-card group flex w-full flex-col gap-1.5 rounded-xl px-2.5 py-2 text-left transition-colors hover:border-brand-300/70 dark:hover:border-brand-700/60 ${
          open ? "border-brand-400/70 dark:border-brand-600/60" : ""
        }`}
      >
        <div className="flex items-center justify-between gap-1.5">
          <span className="flex min-w-0 items-center gap-1.5">
            {allDone ? (
              <CheckCircle2
                className="h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400"
                aria-hidden="true"
              />
            ) : (
              <Compass
                className="h-3.5 w-3.5 shrink-0 text-brand-600 dark:text-brand-400"
                aria-hidden="true"
              />
            )}
            <span className="truncate text-[11px] font-semibold text-zinc-800 dark:text-zinc-100">
              {t("onboarding.quickstart.title")}
            </span>
          </span>
          <span className="flex shrink-0 items-center gap-0.5">
            <span className="font-mono text-[10px] font-semibold tabular-nums text-zinc-500 dark:text-zinc-400">
              {progressText}
            </span>
            <ChevronRight
              className={`h-3 w-3 text-zinc-400 transition-transform duration-150 ${
                open
                  ? "translate-x-0.5 text-brand-600 dark:text-brand-400"
                  : "group-hover:translate-x-0.5"
              }`}
              aria-hidden="true"
            />
          </span>
        </div>

        {nextStep ? (
          <div className="truncate text-[10px] leading-tight text-zinc-500 dark:text-zinc-400">
            {t("onboarding.quickstart.nextStep", { step: nextStep.title })}
          </div>
        ) : (
          <div className="truncate text-[10px] leading-tight text-emerald-600 dark:text-emerald-400">
            {t("onboarding.quickstart.allDoneTitle")}
          </div>
        )}

        <div
          role="progressbar"
          aria-valuenow={completedCount}
          aria-valuemin={0}
          aria-valuemax={totalCount}
          className="h-1 w-full overflow-hidden rounded-full bg-zinc-200 dark:bg-zinc-800"
        >
          <div
            className={`h-full w-full origin-left rounded-full transition-transform duration-200 ${
              allDone ? "bg-emerald-500" : "bg-brand-600 dark:bg-brand-400"
            }`}
            style={{ transform: `scaleX(${progressRatio})` }}
          />
        </div>
      </button>
      {modalNode}
    </div>
  );
}
