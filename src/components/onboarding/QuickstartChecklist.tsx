import { useState, type ReactNode } from "react";
import {
  ArrowRight,
  CheckCircle2,
  ChevronDown,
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

export interface QuickstartChecklistProps {
  hasAccounts: boolean;
  hasBoundAgents: boolean;
  detectedAgentCount: number;
  gatewayRunning: boolean;
  gatewayAddr: string;
  gatewayBusy: boolean;
  capsuleEnabled: boolean;
  capsuleBusy?: boolean;
  initialCollapsed?: boolean;
  onCollapsedChange?: (collapsed: boolean) => void;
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

export function QuickstartChecklist({
  hasAccounts,
  hasBoundAgents,
  detectedAgentCount,
  gatewayRunning,
  gatewayAddr,
  gatewayBusy,
  capsuleEnabled,
  capsuleBusy = false,
  initialCollapsed = false,
  onCollapsedChange,
  onAddAccount,
  onOpenAgents,
  onStartGateway,
  onEnableCapsule,
  onOpenRouting,
  onDismiss,
}: QuickstartChecklistProps) {
  const { t } = useI18n();
  const [collapsed, setCollapsed] = useState(initialCollapsed);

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

  const toggleCollapsed = () => {
    const next = !collapsed;
    setCollapsed(next);
    onCollapsedChange?.(next);
  };

  return (
    <section
      aria-label={t("onboarding.quickstart.title")}
      className="surface-card mx-4 mb-1 mt-3 shrink-0 overflow-hidden"
    >
      <div className="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5">
        <div className="flex min-w-0 flex-1 items-center gap-2.5">
          <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-control bg-brand-500/10 text-brand-600 dark:text-brand-400">
            {allDone ? (
              <CheckCircle2 className="h-4 w-4 text-emerald-600 dark:text-emerald-400" aria-hidden="true" />
            ) : (
              <Compass className="h-3.5 w-3.5" aria-hidden="true" />
            )}
          </span>
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                {allDone
                  ? t("onboarding.quickstart.allDoneTitle")
                  : t("onboarding.quickstart.title")}
              </span>
              <span className="badge badge-neutral font-mono tabular-nums">
                {t("onboarding.quickstart.progress", {
                  done: completedCount,
                  total: totalCount,
                })}
              </span>
            </div>
            {!collapsed && (
              <p className="mt-0.5 truncate text-[11px] text-zinc-500 dark:text-zinc-400">
                {allDone
                  ? t("onboarding.quickstart.allDoneDesc")
                  : t("onboarding.quickstart.subtitle")}
              </p>
            )}
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-2">
          <div
            role="progressbar"
            aria-valuenow={completedCount}
            aria-valuemin={0}
            aria-valuemax={totalCount}
            className="hidden h-1.5 w-20 overflow-hidden rounded-full bg-zinc-200 dark:bg-zinc-800 sm:block"
          >
            <div
              className={`h-full w-full origin-left rounded-full transition-transform duration-200 ${
                allDone ? "bg-emerald-500" : "bg-brand-600 dark:bg-brand-400"
              }`}
              style={{ transform: `scaleX(${progressRatio})` }}
            />
          </div>
          <button
            type="button"
            aria-expanded={!collapsed}
            aria-label={
              collapsed
                ? t("onboarding.quickstart.expandAria")
                : t("onboarding.quickstart.collapseAria")
            }
            onClick={toggleCollapsed}
            className="flex h-6 w-6 items-center justify-center rounded-md text-zinc-500 transition-colors hover:bg-zinc-100 hover:text-zinc-800 dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
          >
            <ChevronDown
              className={`h-3.5 w-3.5 transition-transform duration-150 ${
                collapsed ? "" : "rotate-180"
              }`}
              aria-hidden="true"
            />
          </button>
          <button
            type="button"
            aria-label={t("onboarding.quickstart.dismissAria")}
            title={t("onboarding.quickstart.dismissAria")}
            onClick={onDismiss}
            className="flex h-6 w-6 items-center justify-center rounded-md text-zinc-500 transition-colors hover:bg-zinc-100 hover:text-zinc-800 dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
          >
            <X className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>
      </div>

      {!collapsed && (
        <div className="border-t border-zinc-200/70 px-3.5 pb-3 pt-2.5 dark:border-white/[0.06]">
          <div className="grid grid-cols-1 gap-2 lg:grid-cols-2">
            {steps.map((step) => (
              <div
                key={step.id}
                data-testid={`quickstart-step-${step.id}`}
                data-done={step.done ? "true" : "false"}
                className={`flex items-center justify-between gap-2.5 rounded-lg border px-2.5 py-2 transition-colors ${
                  step.done
                    ? "border-emerald-200/70 bg-emerald-50/40 dark:border-emerald-900/40 dark:bg-emerald-950/20"
                    : "border-zinc-200/80 bg-zinc-50/50 dark:border-white/[0.07] dark:bg-white/[0.02]"
                }`}
              >
                <div className="flex min-w-0 flex-1 items-start gap-2">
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
                    onClick={step.onAction}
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

          {allDone && (
            <div className="mt-2.5 flex flex-wrap items-center justify-end gap-2">
              <button
                type="button"
                onClick={onOpenRouting}
                className="btn btn-sm btn-secondary gap-1 text-[11px]"
              >
                <Route className="h-3 w-3" aria-hidden="true" />
                {t("onboarding.quickstart.viewRoutingAction")}
              </button>
              <button
                type="button"
                onClick={onDismiss}
                className="btn btn-sm btn-primary gap-1 text-[11px]"
              >
                {t("onboarding.quickstart.finishAction")}
                <ArrowRight className="h-3 w-3" aria-hidden="true" />
              </button>
            </div>
          )}
        </div>
      )}
    </section>
  );
}
