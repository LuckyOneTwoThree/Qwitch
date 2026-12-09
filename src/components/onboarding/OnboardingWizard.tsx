import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  ArrowLeft,
  ArrowRight,
  Check,
  Compass,
  Globe2,
  KeyRound,
  Layers,
  Loader2,
  Lock,
  Moon,
  Radar,
  ShieldCheck,
  Sparkles,
  Sun,
} from "lucide-react";
import {
  getPluginCatalog,
  loadPluginCatalog,
  setPluginCatalog,
  usePluginCatalog,
} from "../../domain/pluginCatalog";
import { getAgentDisplayName, getToolBrandMeta } from "../../domain/toolRegistry";
import { getResolvedLocale, setGlobalLocale, useI18n } from "../../i18n";
import type { PluginItemDto } from "../../types/plugin";
import { AgentBrandIcon, type AgentIconKind } from "../AgentBrandIcon";
import { QwitchLogo, ToolBrandIcon } from "../ToolBrandIcon";
import { WindowsWindowControls } from "../WindowsWindowControls";
import {
  CHINA_EGRESS_IDS,
  computePresetSelection,
  INTERNATIONAL_EGRESS_IDS,
  isChinaEgress,
  isInternationalEgress,
  markOnboardingCompleted,
  type OnboardingPresetId,
} from "./onboardingPresets";

export interface OnboardingWizardProps {
  open: boolean;
  isTauriRuntime: boolean;
  detectedAgentIds: ReadonlySet<string>;
  theme?: "light" | "dark";
  onToggleTheme?: () => void;
  onComplete: () => void;
  onSkip: () => void;
  onToast?: (message: string, tone?: "success" | "error" | "warning" | "info") => void;
}

type WizardStep = 0 | 1 | 2;
type EgressFilter = "all" | "global" | "china";

function protocolLabel(protocol?: string): string {
  switch (protocol) {
    case "anthropic_messages":
      return "Anthropic Messages";
    case "openai_responses":
      return "OpenAI Responses";
    case "openai_chat":
    default:
      return "OpenAI Chat";
  }
}

function isMacPlatform(): boolean {
  if (typeof navigator === "undefined") return false;
  return /mac/i.test(navigator.platform || navigator.userAgent);
}

function isInteractiveTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  return !!target.closest('button, a, input, select, textarea, [role="button"], [role="tab"]');
}

export function OnboardingWizard({
  open,
  isTauriRuntime,
  detectedAgentIds,
  theme = "light",
  onToggleTheme,
  onComplete,
  onSkip,
  onToast,
}: OnboardingWizardProps) {
  const { t } = useI18n();
  const locale = getResolvedLocale();
  const catalogEntries = usePluginCatalog();
  const isMac = useMemo(() => isMacPlatform(), []);

  const [step, setStep] = useState<WizardStep>(0);
  const [plugins, setPlugins] = useState<PluginItemDto[]>([]);
  const [loadingPlugins, setLoadingPlugins] = useState(false);
  const [saving, setSaving] = useState(false);
  const [egressFilter, setEgressFilter] = useState<EgressFilter>("all");
  const [activePreset, setActivePreset] = useState<OnboardingPresetId>(() =>
    locale === "en" ? "global" : "china"
  );
  const [selectedEgress, setSelectedEgress] = useState<Set<string>>(() => new Set());
  const [selectedIngress, setSelectedIngress] = useState<Set<string>>(() => new Set());

  const dragCleanupRef = useRef<(() => void) | null>(null);
  useEffect(() => () => dragCleanupRef.current?.(), []);

  const onHeaderMouseDown = (e: React.MouseEvent<HTMLElement>) => {
    if (e.button !== 0 || isInteractiveTarget(e.target) || !isTauriRuntime) return;
    dragCleanupRef.current?.();
    const startX = e.clientX;
    const startY = e.clientY;
    let moved = false;
    const cleanup = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", cleanup);
      window.removeEventListener("blur", cleanup);
      if (dragCleanupRef.current === cleanup) dragCleanupRef.current = null;
    };
    const onMove = (ev: MouseEvent) => {
      if (moved || Math.hypot(ev.clientX - startX, ev.clientY - startY) < 4) return;
      moved = true;
      cleanup();
      void getCurrentWindow()
        .startDragging()
        .catch(() => {});
    };
    dragCleanupRef.current = cleanup;
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", cleanup);
    window.addEventListener("blur", cleanup);
  };

  const builtinEgress = useMemo(
    () =>
      plugins.filter(
        (p) => p.source === "builtin" && (p.kind === "egress" || p.kind === "hybrid")
      ),
    [plugins]
  );

  const builtinIngress = useMemo(
    () =>
      plugins.filter(
        (p) => p.source === "builtin" && (p.kind === "ingress" || p.kind === "hybrid")
      ),
    [plugins]
  );

  const filteredEgress = useMemo(() => {
    if (egressFilter === "global") {
      return builtinEgress.filter((p) => isInternationalEgress(p.id));
    }
    if (egressFilter === "china") {
      return builtinEgress.filter((p) => isChinaEgress(p.id));
    }
    return builtinEgress;
  }, [builtinEgress, egressFilter]);

  const applyPreset = useCallback(
    (
      preset: OnboardingPresetId,
      egressList: ReadonlyArray<PluginItemDto>,
      ingressList: ReadonlyArray<PluginItemDto>
    ) => {
      setActivePreset(preset);
      const next = computePresetSelection(preset, egressList, ingressList, detectedAgentIds);
      setSelectedEgress(next.egress);
      setSelectedIngress(next.ingress);
    },
    [detectedAgentIds]
  );

  useEffect(() => {
    if (!open) return;
    setStep(0);
    setEgressFilter("all");
    let cancelled = false;

    const hydrate = async () => {
      setLoadingPlugins(true);
      try {
        let loaded: PluginItemDto[] = [];
        if (isTauriRuntime) {
          loaded = await invoke<PluginItemDto[]>("list_plugins_cmd");
        } else {
          loaded = getPluginCatalog().map((entry) => ({
            id: entry.id,
            name: entry.name,
            version: "1.0.0",
            order: entry.order,
            kind: entry.kind,
            transport: "builtin",
            source: entry.source,
            enabled: entry.enabled ?? true,
            added: entry.added ?? true,
            egressOrder: entry.egressOrder,
            ingressOrder: entry.ingressOrder,
            overridesBuiltin: false,
            shortTagline: entry.brand?.shortTagline ?? "",
            brand: entry.brand ?? { shortTagline: "" },
            reasoningEfforts: [],
            wireProtocols: [],
            permissions: [],
          }));
        }
        if (cancelled) return;
        setPlugins(loaded);
        const egressList = loaded.filter(
          (p) => p.source === "builtin" && (p.kind === "egress" || p.kind === "hybrid")
        );
        const ingressList = loaded.filter(
          (p) => p.source === "builtin" && (p.kind === "ingress" || p.kind === "hybrid")
        );
        const initialPreset: OnboardingPresetId =
          getResolvedLocale() === "en" ? "global" : "china";
        applyPreset(initialPreset, egressList, ingressList);
      } catch {
        // Fallback silently
      } finally {
        if (!cancelled) setLoadingPlugins(false);
      }
    };

    void hydrate();
    return () => {
      cancelled = true;
    };
  }, [open, isTauriRuntime, applyPreset, catalogEntries.length]);

  const handleSkip = useCallback(() => {
    markOnboardingCompleted();
    onSkip();
  }, [onSkip]);

  const handleFinish = useCallback(async () => {
    setSaving(true);
    try {
      const desired = new Set<string>([...selectedEgress, ...selectedIngress]);
      if (isTauriRuntime) {
        let latest: PluginItemDto[] | null = null;
        for (const p of plugins) {
          if (p.source !== "builtin") continue;
          const currentlyActive = p.added && p.enabled;
          const shouldBeActive = desired.has(p.id);
          if (shouldBeActive && !currentlyActive) {
            latest = await invoke<PluginItemDto[]>("add_plugin_cmd", { pluginId: p.id });
          } else if (!shouldBeActive && currentlyActive) {
            latest = await invoke<PluginItemDto[]>("remove_plugin_cmd", {
              pluginId: p.id,
              purgeData: false,
            });
          }
        }
        if (latest) {
          setPluginCatalog(latest);
        } else {
          await loadPluginCatalog();
        }
      } else {
        const updated = getPluginCatalog().map((entry) => {
          if (entry.source !== "builtin") return entry;
          const active = desired.has(entry.id);
          return { ...entry, added: active, enabled: active };
        });
        setPluginCatalog(updated);
      }

      markOnboardingCompleted();
      onToast?.(t("onboarding.toastSaved"), "success");
      onComplete();
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      onToast?.(message, "error");
    } finally {
      setSaving(false);
    }
  }, [selectedEgress, selectedIngress, isTauriRuntime, plugins, onToast, t, onComplete]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        if (step > 0) {
          setStep((prev) => (prev > 0 ? ((prev - 1) as WizardStep) : 0));
        } else {
          handleSkip();
        }
      } else if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
        e.preventDefault();
        if (step < 2) {
          setStep((prev) => (prev < 2 ? ((prev + 1) as WizardStep) : 2));
        } else if (!saving) {
          void handleFinish();
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, step, saving, handleSkip, handleFinish]);

  if (!open) return null;

  const toggleEgress = (id: string) => {
    setSelectedEgress((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const toggleIngress = (id: string) => {
    setSelectedIngress((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const stepLabels = [
    t("onboarding.step.welcome"),
    t("onboarding.step.subscriptions"),
    t("onboarding.step.agents"),
  ];

  const selectedEgressList = builtinEgress.filter((p) => selectedEgress.has(p.id));
  const selectedIngressList = builtinIngress.filter((p) => selectedIngress.has(p.id));

  const presetCards: Array<{
    id: OnboardingPresetId;
    title: string;
    desc: string;
    icon: React.ReactNode;
    previewIds: readonly string[];
    badge?: string;
  }> = [
    {
      id: "global",
      title: t("onboarding.preset.globalTitle"),
      desc: t("onboarding.preset.globalDesc"),
      icon: <Globe2 className="h-4 w-4 text-emerald-600 dark:text-emerald-400" />,
      previewIds: INTERNATIONAL_EGRESS_IDS,
      badge: locale === "en" ? t("onboarding.recommended") : undefined,
    },
    {
      id: "china",
      title: t("onboarding.preset.chinaTitle"),
      desc: t("onboarding.preset.chinaDesc"),
      icon: <Sparkles className="h-4 w-4 text-teal-600 dark:text-teal-400" />,
      previewIds: CHINA_EGRESS_IDS.slice(0, 4),
      badge: locale !== "en" ? t("onboarding.recommended") : undefined,
    },
    {
      id: "detected",
      title: t("onboarding.preset.detectedTitle"),
      desc: t("onboarding.preset.detectedDesc", { count: detectedAgentIds.size }),
      icon: <Radar className="h-4 w-4 text-sky-600 dark:text-sky-400" />,
      previewIds: Array.from(detectedAgentIds).slice(0, 4),
      badge:
        detectedAgentIds.size > 0
          ? t("onboarding.detectedCountBadge", { count: detectedAgentIds.size })
          : undefined,
    },
    {
      id: "all",
      title: t("onboarding.preset.allTitle"),
      desc: t("onboarding.preset.allDesc"),
      icon: <Layers className="h-4 w-4 text-zinc-600 dark:text-zinc-300" />,
      previewIds: ["codex_sub", "github_copilot", "trae_cn", "qoder_cn"],
    },
  ];

  return (
    <section
      aria-label={t("onboarding.dialogAria")}
      className="relative flex h-full w-full flex-col overflow-hidden bg-[#FAFBFB] text-zinc-900 select-none dark:bg-[#090A0C] dark:text-zinc-100"
    >
      {/* Subtle architectural dot-grid + horizon emerald glow */}
      <div
        aria-hidden="true"
        className="pointer-events-none absolute inset-0 opacity-[0.45] dark:opacity-[0.22]"
        style={{
          backgroundImage:
            "radial-gradient(circle at 1px 1px, rgb(148 163 184 / 0.35) 1px, transparent 0)",
          backgroundSize: "24px 24px",
        }}
      />
      <div
        aria-hidden="true"
        className="pointer-events-none absolute -top-40 left-1/2 h-[420px] w-[860px] -translate-x-1/2 rounded-full bg-gradient-to-b from-emerald-500/14 via-teal-400/8 to-transparent blur-3xl dark:from-emerald-500/18 dark:via-teal-500/8"
      />

      {/* Borderless Native Window Header */}
      <header
        onMouseDown={onHeaderMouseDown}
        className={`relative z-10 flex h-12 shrink-0 items-center justify-between border-b border-zinc-200/70 bg-white/70 px-4 backdrop-blur-xl dark:border-white/[0.07] dark:bg-zinc-950/60 ${
          isTauriRuntime && isMac ? "pl-20" : "pl-5"
        }`}
      >
        <div className="flex items-center gap-2.5">
          <QwitchLogo size="sm" />
          <span className="text-[13px] font-semibold tracking-tight text-zinc-900 dark:text-zinc-50">
            Qwitch
          </span>
          <span className="hidden rounded-full bg-emerald-500/12 px-2 py-0.5 text-label-xs font-medium text-emerald-700 sm:inline-flex dark:bg-emerald-500/18 dark:text-emerald-300">
            {t("onboarding.badgeLocalFirst")}
          </span>
        </div>

        {/* Center 3-Step Segmented Indicator */}
        <nav
          aria-label={t("onboarding.stepperAria")}
          className="hidden items-center gap-1 rounded-full border border-zinc-200/80 bg-zinc-100/75 p-0.5 md:flex dark:border-white/[0.08] dark:bg-white/[0.04]"
        >
          {stepLabels.map((label, idx) => {
            const isCurrent = step === idx;
            const isDone = step > idx;
            return (
              <button
                key={label}
                type="button"
                onClick={() => setStep(idx as WizardStep)}
                className={`inline-flex items-center gap-1.5 rounded-full px-3 py-1 text-label-xs font-medium transition ${
                  isCurrent
                    ? "bg-white text-zinc-900 shadow-2xs dark:bg-zinc-800 dark:text-zinc-50"
                    : isDone
                      ? "text-emerald-700 hover:text-emerald-800 dark:text-emerald-400 dark:hover:text-emerald-300"
                      : "text-zinc-500 hover:text-zinc-900 dark:text-zinc-400 dark:hover:text-zinc-100"
                }`}
              >
                <span
                  className={`flex h-4 w-4 items-center justify-center rounded-full text-[10px] tabular-nums ${
                    isCurrent
                      ? "bg-zinc-900 text-white dark:bg-emerald-500 dark:text-zinc-950"
                      : isDone
                        ? "bg-emerald-500/15 text-emerald-700 dark:bg-emerald-500/20 dark:text-emerald-300"
                        : "bg-zinc-200/80 text-zinc-600 dark:bg-white/[0.08] dark:text-zinc-400"
                  }`}
                >
                  {isDone ? <Check className="h-2.5 w-2.5" strokeWidth={3} /> : idx + 1}
                </span>
                <span>{label}</span>
              </button>
            );
          })}
        </nav>

        {/* Right Controls: Language + Theme + Windows Controls */}
        <div className="flex items-center gap-2">
          <div
            role="group"
            aria-label={t("onboarding.languageAria")}
            className="inline-flex items-center rounded-lg border border-zinc-200/80 bg-zinc-100/80 p-0.5 dark:border-white/[0.08] dark:bg-zinc-900"
          >
            {(
              [
                ["en", "EN"],
                ["zh-CN", "简"],
                ["zh-TW", "繁"],
              ] as const
            ).map(([loc, label]) => (
              <button
                key={loc}
                type="button"
                aria-pressed={locale === loc}
                onClick={() => setGlobalLocale(loc)}
                className={`rounded-md px-2 py-0.5 text-label-xs font-medium transition ${
                  locale === loc
                    ? "bg-white text-zinc-900 shadow-2xs dark:bg-zinc-800 dark:text-zinc-50"
                    : "text-zinc-500 hover:text-zinc-900 dark:text-zinc-400 dark:hover:text-zinc-100"
                }`}
              >
                {label}
              </button>
            ))}
          </div>

          {onToggleTheme && (
            <button
              type="button"
              onClick={onToggleTheme}
              title={t("common.toggleTheme")}
              aria-label={t("common.toggleThemeAria")}
              className="btn btn-icon btn-secondary h-7 w-7"
            >
              {theme === "dark" ? (
                <Sun className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <Moon className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </button>
          )}
          <WindowsWindowControls />
        </div>
      </header>

      {/* Main Content Stage */}
      {loadingPlugins ? (
        <main className="relative z-10 flex min-h-0 flex-1 items-center justify-center gap-2 text-sm text-zinc-500">
          <Loader2 className="h-4 w-4 animate-spin" />
          <span>{t("common.loading")}</span>
        </main>
      ) : step === 0 ? (
        /* Step 0: Monumental Centered Welcome Stage */
        <main className="relative z-10 flex min-h-0 flex-1 flex-col items-center justify-center overflow-y-auto px-6 py-8">
          <div className="w-full max-w-3xl">
            <div className="flex flex-col items-center text-center">
              <div className="relative flex items-center justify-center">
                <div
                  aria-hidden="true"
                  className="absolute h-20 w-20 rounded-full border border-emerald-500/20 bg-emerald-500/[0.05] dark:border-emerald-400/20"
                />
                <QwitchLogo size="md" />
              </div>

              <h1 className="mt-6 text-3xl font-semibold tracking-[-0.035em] text-zinc-900 sm:text-[40px] sm:leading-[1.1] dark:text-zinc-50">
                {t("onboarding.welcomeTitle")}
              </h1>
              <p className="mt-3 max-w-xl text-sm leading-relaxed text-zinc-600 dark:text-zinc-400">
                {t("onboarding.welcomeSubtitle")}
              </p>
            </div>

            {/* 4 Tactile Starting Stack Cards */}
            <div className="mt-8 grid grid-cols-1 gap-3 sm:grid-cols-2">
              {presetCards.map((card) => {
                const selected = activePreset === card.id;
                return (
                  <button
                    key={card.id}
                    type="button"
                    aria-pressed={selected}
                    onClick={() => applyPreset(card.id, builtinEgress, builtinIngress)}
                    className={`group relative flex flex-col justify-between rounded-panel border p-4 text-left transition duration-150 ${
                      selected
                        ? "border-emerald-500/75 bg-white shadow-card ring-1 ring-emerald-500/25 dark:border-emerald-400/60 dark:bg-zinc-900/90"
                        : "border-zinc-200/85 bg-white/80 hover:border-zinc-300 hover:bg-white dark:border-white/[0.08] dark:bg-zinc-900/50 dark:hover:border-white/[0.16] dark:hover:bg-zinc-900/80"
                    }`}
                  >
                    <div>
                      <div className="flex items-center justify-between gap-2">
                        <div className="flex items-center gap-2.5">
                          <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-control bg-zinc-100 dark:bg-white/[0.06]">
                            {card.icon}
                          </div>
                          <span className="text-[13px] font-semibold text-zinc-900 dark:text-zinc-50">
                            {card.title}
                          </span>
                        </div>
                        <div className="flex items-center gap-1.5">
                          {card.badge && (
                            <span className="rounded-full bg-emerald-500/12 px-2 py-0.5 text-label-xs font-medium text-emerald-700 dark:bg-emerald-500/18 dark:text-emerald-300">
                              {card.badge}
                            </span>
                          )}
                          <span
                            className={`flex h-4.5 w-4.5 items-center justify-center rounded-full border transition ${
                              selected
                                ? "animate-check-pop border-emerald-600 bg-emerald-600 text-white dark:border-emerald-500 dark:bg-emerald-500"
                                : "border-zinc-300 dark:border-zinc-700"
                            }`}
                          >
                            {selected && <Check className="h-3 w-3" strokeWidth={2.8} />}
                          </span>
                        </div>
                      </div>
                      <p className="mt-2.5 text-xs leading-relaxed text-zinc-500 dark:text-zinc-400">
                        {card.desc}
                      </p>
                    </div>

                    {card.previewIds.length > 0 && (
                      <div className="mt-3.5 flex items-center gap-1.5 border-t border-zinc-100 pt-2.5 dark:border-white/[0.05]">
                        {card.previewIds.map((id) =>
                          card.id === "detected" ? (
                            <AgentBrandIcon key={id} agentId={id as AgentIconKind} size="xs" />
                          ) : (
                            <ToolBrandIcon key={id} toolId={id} size="xs" />
                          )
                        )}
                      </div>
                    )}
                  </button>
                );
              })}
            </div>
          </div>
        </main>
      ) : (
        /* Steps 1 & 2: Full-Window Split Workbench + Living Topology Preview */
        <main className="relative z-10 flex min-h-0 flex-1 overflow-hidden">
          {/* Left Selection Stage */}
          <div className="min-w-0 flex-1 overflow-y-auto px-6 py-6 sm:px-8">
            <div className="mx-auto max-w-3xl space-y-5">
              {step === 1 ? (
                <>
                  <div className="flex flex-wrap items-end justify-between gap-3">
                    <div>
                      <h1 className="text-2xl font-semibold tracking-[-0.025em] text-zinc-900 dark:text-zinc-50">
                        {t("onboarding.egressTitle")}
                      </h1>
                      <p className="mt-1 text-xs text-zinc-500 dark:text-zinc-400">
                        {t("onboarding.egressSubtitle")}
                      </p>
                    </div>
                    <div className="flex items-center gap-2.5">
                      <div className="inline-flex rounded-lg border border-zinc-200/80 bg-zinc-100/80 p-0.5 dark:border-white/[0.08] dark:bg-zinc-900">
                        {(
                          [
                            ["all", t("onboarding.filter.all")],
                            ["global", t("onboarding.filter.global")],
                            ["china", t("onboarding.filter.china")],
                          ] as const
                        ).map(([id, label]) => (
                          <button
                            key={id}
                            type="button"
                            onClick={() => setEgressFilter(id)}
                            className={`rounded-md px-2.5 py-1 text-label-xs font-medium transition ${
                              egressFilter === id
                                ? "bg-white text-zinc-900 shadow-2xs dark:bg-zinc-800 dark:text-zinc-100"
                                : "text-zinc-500 hover:text-zinc-900 dark:text-zinc-400 dark:hover:text-zinc-100"
                            }`}
                          >
                            {label}
                          </button>
                        ))}
                      </div>
                      <button
                        type="button"
                        onClick={() => {
                          const allVisible = filteredEgress.every((p) =>
                            selectedEgress.has(p.id)
                          );
                          setSelectedEgress((prev) => {
                            const next = new Set(prev);
                            for (const p of filteredEgress) {
                              if (allVisible) next.delete(p.id);
                              else next.add(p.id);
                            }
                            return next;
                          });
                        }}
                        className="text-label-xs font-medium text-emerald-700 hover:underline dark:text-emerald-400"
                      >
                        {filteredEgress.every((p) => selectedEgress.has(p.id))
                          ? t("onboarding.clearVisible")
                          : t("onboarding.selectVisible")}
                      </button>
                    </div>
                  </div>

                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                    {filteredEgress.map((plugin) => {
                      const isSelected = selectedEgress.has(plugin.id);
                      const brand = getToolBrandMeta(plugin.id);
                      const caps = plugin.accountCapabilities;
                      return (
                        <button
                          key={plugin.id}
                          type="button"
                          aria-pressed={isSelected}
                          onClick={() => toggleEgress(plugin.id)}
                          className={`group flex items-start gap-3.5 rounded-card border p-4 text-left transition duration-150 ${
                            isSelected
                              ? "border-emerald-500/75 bg-white shadow-card ring-1 ring-emerald-500/25 dark:border-emerald-400/60 dark:bg-zinc-900/90"
                              : "border-zinc-200/85 bg-white/80 hover:border-zinc-300 hover:bg-white dark:border-white/[0.08] dark:bg-zinc-900/50 dark:hover:border-white/[0.16]"
                          }`}
                        >
                          <ToolBrandIcon toolId={plugin.id} size="md" />
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center justify-between gap-2">
                              <span className="truncate text-[13px] font-semibold text-zinc-900 dark:text-zinc-50">
                                {brand.name}
                              </span>
                              <span
                                className={`flex h-4.5 w-4.5 shrink-0 items-center justify-center rounded-full border transition ${
                                  isSelected
                                    ? "animate-check-pop border-emerald-600 bg-emerald-600 text-white dark:border-emerald-500 dark:bg-emerald-500"
                                    : "border-zinc-300 bg-transparent dark:border-zinc-700"
                                }`}
                              >
                                {isSelected && <Check className="h-3 w-3" strokeWidth={2.8} />}
                              </span>
                            </div>
                            <p className="mt-1 line-clamp-1 text-label-xs text-zinc-500 dark:text-zinc-400">
                              {brand.shortTagline || plugin.shortTagline}
                            </p>
                            <div className="mt-2.5 flex flex-wrap gap-1.5">
                              {caps?.supportsQuotaQuery && (
                                <span className="rounded bg-zinc-100 px-1.5 py-0.5 text-label-xs text-zinc-600 dark:bg-white/[0.06] dark:text-zinc-300">
                                  {t("onboarding.cap.quota")}
                                </span>
                              )}
                              {caps?.supportsClientSwitch && (
                                <span className="rounded bg-zinc-100 px-1.5 py-0.5 text-label-xs text-zinc-600 dark:bg-white/[0.06] dark:text-zinc-300">
                                  {t("onboarding.cap.switch")}
                                </span>
                              )}
                              {plugin.id === "claude_sub" ? (
                                <span className="rounded bg-amber-500/12 px-1.5 py-0.5 text-label-xs text-amber-700 dark:bg-amber-500/18 dark:text-amber-300">
                                  {t("onboarding.cap.compliance")}
                                </span>
                              ) : (
                                plugin.wireProtocols.length > 0 && (
                                  <span className="rounded bg-emerald-500/10 px-1.5 py-0.5 text-label-xs text-emerald-700 dark:bg-emerald-500/16 dark:text-emerald-300">
                                    {t("onboarding.cap.pool")}
                                  </span>
                                )
                              )}
                            </div>
                          </div>
                        </button>
                      );
                    })}
                  </div>

                  <div className="flex items-center gap-2 rounded-control border border-zinc-200/75 bg-white/75 px-3.5 py-2.5 text-label-xs text-zinc-600 dark:border-white/[0.07] dark:bg-white/[0.025] dark:text-zinc-400">
                    <KeyRound className="h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400" />
                    <span>{t("onboarding.apiAssetsNote")}</span>
                  </div>
                </>
              ) : (
                <>
                  <div className="flex flex-wrap items-end justify-between gap-3">
                    <div>
                      <h1 className="text-2xl font-semibold tracking-[-0.025em] text-zinc-900 dark:text-zinc-50">
                        {t("onboarding.ingressTitle")}
                      </h1>
                      <p className="mt-1 text-xs text-zinc-500 dark:text-zinc-400">
                        {t("onboarding.ingressSubtitle")}
                      </p>
                    </div>
                    <button
                      type="button"
                      onClick={() => {
                        const allSelected = builtinIngress.every((p) =>
                          selectedIngress.has(p.id)
                        );
                        setSelectedIngress(
                          allSelected ? new Set() : new Set(builtinIngress.map((p) => p.id))
                        );
                      }}
                      className="text-label-xs font-medium text-emerald-700 hover:underline dark:text-emerald-400"
                    >
                      {builtinIngress.every((p) => selectedIngress.has(p.id))
                        ? t("onboarding.clearVisible")
                        : t("onboarding.selectVisible")}
                    </button>
                  </div>

                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                    {builtinIngress.map((plugin) => {
                      const isSelected = selectedIngress.has(plugin.id);
                      const isDetected = detectedAgentIds.has(plugin.id);
                      const brand = getToolBrandMeta(plugin.id);
                      const displayName = getAgentDisplayName(plugin.id, brand.name);
                      return (
                        <button
                          key={plugin.id}
                          type="button"
                          aria-pressed={isSelected}
                          onClick={() => toggleIngress(plugin.id)}
                          className={`group flex items-start gap-3.5 rounded-card border p-4 text-left transition duration-150 ${
                            isSelected
                              ? "border-emerald-500/75 bg-white shadow-card ring-1 ring-emerald-500/25 dark:border-emerald-400/60 dark:bg-zinc-900/90"
                              : "border-zinc-200/85 bg-white/80 hover:border-zinc-300 hover:bg-white dark:border-white/[0.08] dark:bg-zinc-900/50 dark:hover:border-white/[0.16]"
                          }`}
                        >
                          <AgentBrandIcon agentId={plugin.id as AgentIconKind} size="md" />
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center justify-between gap-2">
                              <span className="truncate text-[13px] font-semibold text-zinc-900 dark:text-zinc-50">
                                {displayName}
                              </span>
                              <span
                                className={`flex h-4.5 w-4.5 shrink-0 items-center justify-center rounded-full border transition ${
                                  isSelected
                                    ? "animate-check-pop border-emerald-600 bg-emerald-600 text-white dark:border-emerald-500 dark:bg-emerald-500"
                                    : "border-zinc-300 bg-transparent dark:border-zinc-700"
                                }`}
                              >
                                {isSelected && <Check className="h-3 w-3" strokeWidth={2.8} />}
                              </span>
                            </div>
                            <p className="mt-1 line-clamp-1 text-label-xs text-zinc-500 dark:text-zinc-400">
                              {brand.shortTagline || plugin.shortTagline}
                            </p>
                            <div className="mt-2.5 flex flex-wrap items-center gap-1.5">
                              <span className="rounded bg-zinc-100 px-1.5 py-0.5 font-mono text-label-xs text-zinc-600 dark:bg-white/[0.06] dark:text-zinc-300">
                                {protocolLabel(plugin.wireProtocols[0])}
                              </span>
                              {isDetected && (
                                <span className="inline-flex items-center gap-1 rounded-full bg-emerald-500/12 px-2 py-0.5 text-label-xs font-medium text-emerald-700 dark:bg-emerald-500/18 dark:text-emerald-300">
                                  <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" />
                                  {t("onboarding.detectedBadge")}
                                </span>
                              )}
                            </div>
                          </div>
                        </button>
                      );
                    })}
                  </div>

                  <div className="flex items-center gap-2 rounded-control border border-zinc-200/75 bg-white/75 px-3.5 py-2.5 text-label-xs text-zinc-600 dark:border-white/[0.07] dark:bg-white/[0.025] dark:text-zinc-400">
                    <Compass className="h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400" />
                    <span>{t("onboarding.pluginCenterNote")}</span>
                  </div>
                </>
              )}
            </div>
          </div>

          {/* Right Living Local Topology Preview Rail */}
          <aside className="hidden w-[340px] shrink-0 flex-col justify-between border-l border-zinc-200/75 bg-white/65 p-6 backdrop-blur-md lg:flex xl:w-[380px] dark:border-white/[0.07] dark:bg-zinc-950/55">
            <div>
              <div className="flex items-center justify-between">
                <span className="text-xs font-semibold tracking-tight text-zinc-800 dark:text-zinc-200">
                  {t("onboarding.topologyTitle")}
                </span>
                <span className="rounded-full bg-emerald-500/12 px-2 py-0.5 font-mono text-[10px] font-medium text-emerald-700 dark:bg-emerald-500/18 dark:text-emerald-300">
                  127.0.0.1:8187
                </span>
              </div>

              {/* Upstreams Box */}
              <div className="mt-4 rounded-card border border-zinc-200/80 bg-zinc-50/80 p-3.5 dark:border-white/[0.07] dark:bg-white/[0.025]">
                <div className="flex items-center justify-between text-label-xs text-zinc-500 dark:text-zinc-400">
                  <span>{t("onboarding.topologyUpstreams")}</span>
                  <span className="tabular-nums">{selectedEgressList.length}</span>
                </div>
                <div className="mt-2.5 flex flex-wrap gap-1.5">
                  {selectedEgressList.slice(0, 6).map((p) => (
                    <span
                      key={p.id}
                      className="inline-flex items-center gap-1.5 rounded-md border border-zinc-200/80 bg-white px-2 py-1 text-label-xs font-medium text-zinc-800 shadow-2xs dark:border-white/[0.08] dark:bg-zinc-900 dark:text-zinc-200"
                    >
                      <ToolBrandIcon toolId={p.id} size="xs" />
                      <span className="max-w-[90px] truncate">{getToolBrandMeta(p.id).name}</span>
                    </span>
                  ))}
                  {selectedEgressList.length > 6 && (
                    <span className="inline-flex items-center rounded-md bg-zinc-200/70 px-2 py-1 text-label-xs font-medium text-zinc-600 dark:bg-white/[0.08] dark:text-zinc-300">
                      +{selectedEgressList.length - 6}
                    </span>
                  )}
                  <span className="inline-flex items-center gap-1 rounded-md border border-dashed border-zinc-300 px-2 py-1 text-label-xs text-zinc-500 dark:border-white/[0.12] dark:text-zinc-400">
                    <KeyRound className="h-3 w-3" />
                    {t("onboarding.topologyApiPresets")}
                  </span>
                </div>
              </div>

              {/* SVG Flow Connector */}
              <div className="flex justify-center py-1" aria-hidden="true">
                <svg width="24" height="26" viewBox="0 0 24 26" fill="none">
                  <path
                    d="M12 0V24M12 24L7 19M12 24L17 19"
                    stroke="currentColor"
                    strokeWidth="1.5"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                    className="text-emerald-500/70"
                  />
                </svg>
              </div>

              {/* Center Local Gateway Node */}
              <div className="rounded-card border border-emerald-500/40 bg-emerald-500/[0.06] p-3.5 dark:border-emerald-400/35 dark:bg-emerald-500/[0.08]">
                <div className="flex items-center gap-2.5">
                  <div className="flex h-7 w-7 items-center justify-center rounded-control bg-emerald-600 text-white shadow-2xs dark:bg-emerald-500 dark:text-zinc-950">
                    <ShieldCheck className="h-4 w-4" />
                  </div>
                  <div className="min-w-0 flex-1">
                    <div className="text-xs font-semibold text-zinc-900 dark:text-zinc-50">
                      {t("onboarding.topologyCore")}
                    </div>
                    <div className="font-mono text-[10px] text-emerald-700 dark:text-emerald-300">
                      AES-256-GCM · 3-Protocol IR · 429 Failover
                    </div>
                  </div>
                </div>
              </div>

              {/* SVG Flow Connector */}
              <div className="flex justify-center py-1" aria-hidden="true">
                <svg width="24" height="26" viewBox="0 0 24 26" fill="none">
                  <path
                    d="M12 0V24M12 24L7 19M12 24L17 19"
                    stroke="currentColor"
                    strokeWidth="1.5"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                    className="text-emerald-500/70"
                  />
                </svg>
              </div>

              {/* Wired Agents Box */}
              <div className="rounded-card border border-zinc-200/80 bg-zinc-50/80 p-3.5 dark:border-white/[0.07] dark:bg-white/[0.025]">
                <div className="flex items-center justify-between text-label-xs text-zinc-500 dark:text-zinc-400">
                  <span>{t("onboarding.topologyAgents")}</span>
                  <span className="tabular-nums">{selectedIngressList.length}</span>
                </div>
                <div className="mt-2.5 flex flex-wrap gap-1.5">
                  {selectedIngressList.length === 0 ? (
                    <span className="text-label-xs text-zinc-400 dark:text-zinc-500">
                      {t("onboarding.topologyEmpty")}
                    </span>
                  ) : (
                    selectedIngressList.map((p) => (
                      <span
                        key={p.id}
                        className="inline-flex items-center gap-1.5 rounded-md border border-zinc-200/80 bg-white px-2 py-1 text-label-xs font-medium text-zinc-800 shadow-2xs dark:border-white/[0.08] dark:bg-zinc-900 dark:text-zinc-200"
                      >
                        <AgentBrandIcon agentId={p.id as AgentIconKind} size="xs" />
                        <span className="max-w-[96px] truncate">
                          {getAgentDisplayName(p.id, getToolBrandMeta(p.id).name)}
                        </span>
                        {detectedAgentIds.has(p.id) && (
                          <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" />
                        )}
                      </span>
                    ))
                  )}
                </div>
              </div>
            </div>

            <div className="mt-4 flex items-center gap-2 border-t border-zinc-200/70 pt-3.5 text-label-xs text-zinc-500 dark:border-white/[0.07] dark:text-zinc-400">
              <Lock className="h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400" />
              <span>{t("onboarding.topologyPrivacy")}</span>
            </div>
          </aside>
        </main>
      )}

      {/* Bottom Navigation Dock */}
      <footer className="relative z-10 flex h-16 shrink-0 items-center justify-between border-t border-zinc-200/75 bg-white/80 px-6 backdrop-blur-xl dark:border-white/[0.08] dark:bg-zinc-950/75">
        <div className="flex items-center gap-3">
          <button
            type="button"
            onClick={handleSkip}
            disabled={saving}
            className="btn btn-sm btn-ghost text-zinc-500 hover:text-zinc-900 dark:text-zinc-400 dark:hover:text-zinc-100"
          >
            {t("onboarding.skip")}
          </button>
          <span className="hidden rounded-full bg-zinc-200/70 px-2.5 py-0.5 text-label-xs font-medium tabular-nums text-zinc-700 sm:inline-flex dark:bg-white/[0.08] dark:text-zinc-300">
            {t("onboarding.summaryCount", {
              egress: selectedEgress.size,
              ingress: selectedIngress.size,
            })}
          </span>
        </div>

        <div className="flex items-center gap-2.5">
          {step > 0 && (
            <button
              type="button"
              onClick={() => setStep((prev) => (prev - 1) as WizardStep)}
              disabled={saving}
              className="btn btn-sm btn-secondary gap-1"
            >
              <ArrowLeft className="h-3.5 w-3.5" />
              {t("onboarding.back")}
            </button>
          )}
          {step < 2 ? (
            <button
              type="button"
              onClick={() => setStep((prev) => (prev + 1) as WizardStep)}
              className="btn btn-sm btn-primary gap-1.5 px-4"
            >
              {t("onboarding.continue")}
              <ArrowRight className="h-3.5 w-3.5" />
            </button>
          ) : (
            <button
              type="button"
              onClick={() => void handleFinish()}
              disabled={saving}
              className="btn btn-sm btn-primary gap-1.5 px-4"
            >
              {saving ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <Check className="h-3.5 w-3.5" />
              )}
              {saving ? t("onboarding.applying") : t("onboarding.finish")}
            </button>
          )}
        </div>
      </footer>
    </section>
  );
}
