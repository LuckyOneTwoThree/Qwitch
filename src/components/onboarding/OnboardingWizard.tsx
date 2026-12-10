import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  ArrowLeft,
  ArrowRight,
  Check,
  ChevronDown,
  Compass,
  Gauge,
  Globe2,
  KeyRound,
  Layers,
  Loader2,
  Lock,
  Moon,
  Plug,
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
import {
  getResolvedLocale,
  setGlobalLocale,
  useI18n,
  type MessageKey,
  type TranslationVars,
} from "../../i18n";
import type { PluginItemDto } from "../../types/plugin";
import { AgentBrandIcon, type AgentIconKind } from "../AgentBrandIcon";
import { QwitchLogo, ToolBrandIcon } from "../ToolBrandIcon";
import { WindowsWindowControls } from "../WindowsWindowControls";
import { EASE, gsap, MOTION, prefersReducedMotion, useGSAP } from "../ui/gsap";
import { useRovingTablist } from "../ui/useRovingTablist";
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
type Translate = (key: MessageKey, vars?: TranslationVars) => string;

/* ---------------------------------------------------------------------------
 * 45° 错位互锁（Offset Interlock）几何常量
 *
 * Qwitch 图腾 = 深炭黑主弧 + 翡翠绿 45° 错位尖角半体。index.css 的
 * .qwt-cut-tr / .qwt-cut-bl 用 clip-path 裁掉卡片的一角；本文件用同样大小的
 * 楔形（wedge）把那个缺口「填」上——于是卡片与品牌尖角互锁，而不是贴图。
 * 边长必须与 index.css 的 --qwt-cut（9px）一致，否则楔形会溢出缺口。
 * ------------------------------------------------------------------------- */
const CUT = 9;

/** 右上角楔形：补上 .qwt-cut-tr 裁掉的三角。 */
const WEDGE_TR: CSSProperties = {
  clipPath: "polygon(0 0, 100% 0, 100% 100%)",
  backgroundImage:
    "linear-gradient(135deg, var(--color-brand-400), var(--color-brand-600))",
};

/** 左下角楔形：补上 .qwt-cut-bl 裁掉的三角（与 .qwt-cut-tr 互为互锁的一对）。 */
const WEDGE_BL: CSSProperties = {
  clipPath: "polygon(0 0, 0 100%, 100% 100%)",
  backgroundImage:
    "linear-gradient(225deg, var(--color-brand-400), var(--color-brand-600))",
};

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

function isWindowsPlatform(): boolean {
  if (typeof navigator === "undefined") return false;
  return /win/i.test(navigator.platform || navigator.userAgent);
}

function isInteractiveTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  return !!target.closest('button, a, input, select, textarea, [role="button"], [role="tab"]');
}

/* ---------------------------------------------------------------------------
 * 拓扑节点
 *
 * 拓扑里的每一个上游 / Agent 都用 .qwt-node 标记：深色圆核 + 翡翠 45° 楔形，
 * 与图腾同源。选中态由「亮起 / 熄灭」表达（GSAP 只动 opacity / scale），
 * 而不是靠彩色块堆砌。
 * ------------------------------------------------------------------------- */
function TopoNode({
  id,
  kind,
  label,
  active,
}: {
  id: string;
  kind: "egress" | "ingress";
  label: string;
  active: boolean;
}) {
  return (
    <span
      data-topo-node={id}
      data-topo-kind={kind}
      className={`inline-flex max-w-full items-center gap-1.5 rounded-md border px-1.5 py-1 text-label-xs font-medium transition-colors duration-150 ${
        active
          ? "border-emerald-500/45 bg-emerald-500/[0.08] text-zinc-900 dark:border-emerald-400/40 dark:bg-emerald-500/[0.1] dark:text-zinc-100"
          : "border-zinc-200/80 bg-white/70 text-zinc-500 opacity-[0.45] dark:border-white/[0.08] dark:bg-zinc-900/60 dark:text-zinc-400"
      }`}
    >
      <span className="qwt-node h-2.5 w-2.5 shrink-0" aria-hidden="true" />
      <span className="truncate">{label}</span>
    </span>
  );
}

/** 45° 折角连接线：呼应图腾的错位尖角，代替呆板的直线箭头。 */
function TopologyConnector({ link }: { link: "upstream" | "agent" }) {
  return (
    <div data-topo-link={link} className="flex justify-center py-1" aria-hidden="true">
      <svg width="28" height="30" viewBox="0 0 28 30" fill="none" className="text-emerald-500/70">
        <path
          d="M14 0V11L7 18V25"
          stroke="currentColor"
          strokeWidth="1.5"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
        <path
          d="M7 25L3.5 21.5M7 25L10.5 21.5"
          stroke="currentColor"
          strokeWidth="1.5"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </svg>
    </div>
  );
}

/* ---------------------------------------------------------------------------
 * 拓扑预览栏（贯穿三步）
 *
 * 「订阅源 → 本机网关 → Agent」这条链路是本页最有价值的设计资产，
 * 因此三步都常驻右侧（lg+）。窄窗下由窄屏摘要条接管，绝不让用户
 * 只看到「一个数字」。
 * ------------------------------------------------------------------------- */
function TopologyRail({
  t,
  egressPlugins,
  ingressPlugins,
  selectedEgress,
  selectedIngress,
}: {
  t: Translate;
  egressPlugins: PluginItemDto[];
  ingressPlugins: PluginItemDto[];
  selectedEgress: ReadonlySet<string>;
  selectedIngress: ReadonlySet<string>;
}) {
  const selectedEgressList = egressPlugins.filter((p) => selectedEgress.has(p.id));
  const selectedIngressList = ingressPlugins.filter((p) => selectedIngress.has(p.id));

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden p-6">
      <div className="flex items-center justify-between gap-2">
        <span className="card-title">{t("onboarding.topologyTitle")}</span>
        <span className="shrink-0 rounded-full bg-emerald-500/12 px-2 py-0.5 font-mono text-[10px] font-medium text-emerald-700 dark:bg-emerald-500/18 dark:text-emerald-300">
          127.0.0.1:8187
        </span>
      </div>
      <p className="mt-1 text-label-xs text-zinc-500 dark:text-zinc-400">
        {t("onboarding.topologyHint")}
      </p>

      <div className="mt-4 min-h-0 flex-1 overflow-y-auto pr-0.5">
        {/* 上游：订阅与资产 */}
        <div className="rounded-card border border-zinc-200/80 bg-zinc-50/80 p-3.5 dark:border-white/[0.07] dark:bg-white/[0.025]">
          <div className="flex items-center justify-between text-label-xs text-zinc-500 dark:text-zinc-400">
            <span>{t("onboarding.topologyUpstreams")}</span>
            <span className="tabular-nums">
              {selectedEgressList.length}/{egressPlugins.length}
            </span>
          </div>
          <div className="mt-2.5 flex flex-wrap gap-1.5">
            {egressPlugins.length === 0 || selectedEgressList.length === 0 ? (
              <span className="text-label-xs text-zinc-400 dark:text-zinc-500">
                {t("onboarding.topologyEmptyUpstreams")}
              </span>
            ) : (
              egressPlugins.map((p) => (
                <TopoNode
                  key={p.id}
                  id={p.id}
                  kind="egress"
                  label={getToolBrandMeta(p.id).name}
                  active={selectedEgress.has(p.id)}
                />
              ))
            )}
            <span className="inline-flex items-center gap-1 rounded-md border border-dashed border-zinc-300 px-2 py-1 text-label-xs text-zinc-500 dark:border-white/[0.12] dark:text-zinc-400">
              <KeyRound className="h-3 w-3" />
              {t("onboarding.topologyApiPresets")}
            </span>
          </div>
        </div>

        <TopologyConnector link="upstream" />

        {/* 本机网关：错位互锁的枢纽（左下切口 + 翡翠楔形） */}
        <div className="relative">
          <div className="qwt-cut-bl rounded-card border border-emerald-500/40 bg-emerald-500/[0.06] p-3.5 dark:border-emerald-400/35 dark:bg-emerald-500/[0.08]">
            <div className="flex items-center gap-2.5">
              <span className="qwt-node h-7 w-7 shrink-0" aria-hidden="true">
                <ShieldCheck className="h-4 w-4" />
              </span>
              <div className="min-w-0 flex-1">
                <div className="card-title">{t("onboarding.topologyCore")}</div>
                <div className="font-mono text-[10px] text-emerald-700 dark:text-emerald-300">
                  AES-256-GCM · 3-Protocol IR · 429 Failover
                </div>
              </div>
            </div>
          </div>
          <span
            aria-hidden="true"
            className="pointer-events-none absolute bottom-0 left-0"
            style={{ ...WEDGE_BL, width: CUT, height: CUT }}
          />
        </div>

        <TopologyConnector link="agent" />

        {/* 下游：已接入的 Agent */}
        <div className="rounded-card border border-zinc-200/80 bg-zinc-50/80 p-3.5 dark:border-white/[0.07] dark:bg-white/[0.025]">
          <div className="flex items-center justify-between text-label-xs text-zinc-500 dark:text-zinc-400">
            <span>{t("onboarding.topologyAgents")}</span>
            <span className="tabular-nums">
              {selectedIngressList.length}/{ingressPlugins.length}
            </span>
          </div>
          <div className="mt-2.5 flex flex-wrap gap-1.5">
            {ingressPlugins.length === 0 || selectedIngressList.length === 0 ? (
              <span className="text-label-xs text-zinc-400 dark:text-zinc-500">
                {t("onboarding.topologyEmpty")}
              </span>
            ) : (
              ingressPlugins.map((p) => (
                <TopoNode
                  key={p.id}
                  id={p.id}
                  kind="ingress"
                  label={getAgentDisplayName(p.id, getToolBrandMeta(p.id).name)}
                  active={selectedIngress.has(p.id)}
                />
              ))
            )}
          </div>
        </div>
      </div>

      <div className="mt-4 flex items-center gap-2 border-t border-zinc-200/70 pt-3.5 text-label-xs text-zinc-500 dark:border-white/[0.07] dark:text-zinc-400">
        <Lock className="h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400" />
        <span>{t("onboarding.topologyPrivacy")}</span>
      </div>
    </div>
  );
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
  const isWindows = useMemo(() => isWindowsPlatform(), []);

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
  /** 窄屏摘要条的展开态 */
  const [narrowExpanded, setNarrowExpanded] = useState(false);
  /** Step 0 按 Esc 后的提示态：不再静默跳过，而是把「跳过会发生什么」讲清楚 */
  const [escHint, setEscHint] = useState(false);

  const dragCleanupRef = useRef<(() => void) | null>(null);
  useEffect(() => () => dragCleanupRef.current?.(), []);

  const onHeaderMouseDown = (e: ReactMouseEvent<HTMLElement>) => {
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
    setNarrowExpanded(false);
    setEscHint(false);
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

  /* -------------------------------------------------------------------------
   * 步骤切换编排
   *
   * 头部（标题 + 计数 / 筛选控件）与内容区挂在同一套 GSAP 编排里：
   * 前进时新内容自下向上进场、上一步内容向上退场；
   * 后退时新内容自上而下进场、旧内容向下退场。
   * 只动 transform / opacity，单次交互 ≤ 420ms。
   * ---------------------------------------------------------------------- */
  const stageRef = useRef<HTMLDivElement>(null);
  const directionRef = useRef<1 | -1>(1);
  const transitionRef = useRef<ReturnType<typeof gsap.to> | null>(null);

  const gotoStep = useCallback(
    (next: WizardStep) => {
      setEscHint(false);
      if (next === step) return;
      directionRef.current = next > step ? 1 : -1;

      const root = stageRef.current;
      const scenes = root
        ? Array.from(root.querySelectorAll<HTMLElement>("[data-scene-root]"))
        : [];
      if (scenes.length === 0 || prefersReducedMotion()) {
        setStep(next);
        return;
      }

      transitionRef.current?.kill();
      transitionRef.current = gsap.to(scenes, {
        opacity: 0,
        y: directionRef.current > 0 ? -10 : 10,
        duration: MOTION.fast,
        ease: EASE.outFast,
        overwrite: "auto",
        onComplete: () => {
          setStep(next);
        },
      });
    },
    [step]
  );

  /** 进场：头部与内容区同一条 timeline，方向随前进 / 后退翻转。 */
  useGSAP(
    () => {
      const root = stageRef.current;
      if (!root) return;
      const head = root.querySelector<HTMLElement>('[data-scene-root="head"]');
      const body = root.querySelector<HTMLElement>('[data-scene-root="body"]');
      const targets = [head, body].filter((el): el is HTMLElement => Boolean(el));
      if (targets.length === 0) return;

      if (prefersReducedMotion()) {
        gsap.set(targets, { opacity: 1, y: 0 });
        return;
      }

      const offset = directionRef.current > 0 ? 12 : -12;
      const timeline = gsap.timeline();
      timeline.fromTo(
        targets,
        { opacity: 0, y: offset },
        {
          opacity: 1,
          y: 0,
          duration: MOTION.base,
          ease: EASE.soft,
          stagger: 0.04,
          overwrite: "auto",
          clearProps: "transform,opacity",
        }
      );
    },
    { dependencies: [step, loadingPlugins], scope: stageRef }
  );

  /** 拓扑节点随勾选实时亮起 / 熄灭（只动 opacity / scale）。 */
  useGSAP(
    () => {
      const root = stageRef.current;
      if (!root) return;
      const nodes = Array.from(root.querySelectorAll<HTMLElement>("[data-topo-node]"));
      const links = Array.from(root.querySelectorAll<HTMLElement>("[data-topo-link]"));

      if (prefersReducedMotion()) {
        nodes.forEach((el) => {
          const on = isTopoNodeActive(el, selectedEgress, selectedIngress);
          gsap.set(el, { opacity: on ? 1 : 0.45, scale: on ? 1 : 0.97 });
        });
        links.forEach((el) => {
          const on =
            el.dataset.topoLink === "upstream"
              ? selectedEgress.size > 0
              : selectedIngress.size > 0;
          gsap.set(el, { opacity: on ? 1 : 0.35 });
        });
        return;
      }

      nodes.forEach((el) => {
        const on = isTopoNodeActive(el, selectedEgress, selectedIngress);
        gsap.to(el, {
          opacity: on ? 1 : 0.45,
          scale: on ? 1 : 0.97,
          duration: MOTION.fast,
          ease: EASE.outFast,
          overwrite: "auto",
        });
      });
      links.forEach((el) => {
        const on =
          el.dataset.topoLink === "upstream"
            ? selectedEgress.size > 0
            : selectedIngress.size > 0;
        gsap.to(el, {
          opacity: on ? 1 : 0.35,
          duration: MOTION.fast,
          ease: EASE.outFast,
          overwrite: "auto",
        });
      });
    },
    { dependencies: [selectedEgress, selectedIngress, loadingPlugins], scope: stageRef }
  );

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        if (step > 0) {
          gotoStep((step - 1) as WizardStep);
        } else {
          // Step 0 不再「Esc = 永久跳过」：改为把跳过的后果讲清楚。
          setEscHint(true);
          onToast?.(t("onboarding.skipHint"), "info");
        }
      } else if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
        e.preventDefault();
        if (step < 2) {
          gotoStep((step + 1) as WizardStep);
        } else if (!saving) {
          void handleFinish();
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, step, saving, handleFinish, gotoStep, onToast, t]);

  const tabListRef = useRef<HTMLDivElement>(null);
  const roving = useRovingTablist(
    ["0", "1", "2"],
    String(step),
    (id) => gotoStep(Number(id) as WizardStep),
    tabListRef
  );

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
    icon: ReactNode;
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

  const stepTitle = step === 1 ? t("onboarding.egressTitle") : t("onboarding.ingressTitle");
  const stepSubtitle =
    step === 1 ? t("onboarding.egressSubtitle") : t("onboarding.ingressSubtitle");
  const stepCountLabel =
    step === 1
      ? t("onboarding.egressCount", {
          selected: selectedEgress.size,
          total: builtinEgress.length,
        })
      : t("onboarding.ingressCount", {
          selected: selectedIngress.size,
          total: builtinIngress.length,
        });

  const shortcutHint = isMac ? "⌘↵" : "Ctrl ↵";

  return (
    <section
      aria-label={t("onboarding.dialogAria")}
      className="relative flex h-full w-full flex-col overflow-hidden bg-[#FAFBFB] text-zinc-900 select-none dark:bg-[#090A0C] dark:text-zinc-100"
    >
      {/* Subtle architectural dot-grid + horizon emerald glow（radial-gradient，无 backdrop-filter / blur） */}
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
        className="pointer-events-none absolute -top-40 left-1/2 h-[420px] w-[860px] -translate-x-1/2 opacity-[0.45] dark:opacity-[0.22]"
        style={{
          backgroundImage:
            "radial-gradient(ellipse 50% 50% at 50% 50%, rgb(16 185 129 / 0.32), rgb(45 212 191 / 0.12) 45%, transparent 72%)",
        }}
      />

      {/* Borderless Native Window Header */}
      <header
        onMouseDown={onHeaderMouseDown}
        className={`relative z-20 flex h-10 shrink-0 items-center justify-between border-b border-zinc-200/70 bg-white pr-3 dark:border-white/[0.07] dark:bg-zinc-950 ${
          isTauriRuntime && isMac ? "pl-[82px]" : "pl-4"
        }`}
      >
        <div className="flex items-center gap-2">
          {isTauriRuntime && isMac && (
            <span aria-hidden="true" className="mr-0.5 h-3.5 w-px bg-zinc-200/90 dark:bg-white/[0.1]" />
          )}
          <QwitchLogo size="sm" />
          <span className="text-[13px] font-semibold tracking-tight text-zinc-900 dark:text-zinc-50">
            Qwitch
          </span>
        </div>

        {/* Center 3-Step Segmented Indicator —— tablist 语义 + 方向键导航 */}
        <nav
          aria-label={t("onboarding.stepperAria")}
          className="hidden h-7 items-center gap-0.5 rounded-full border border-zinc-200/80 bg-zinc-100/80 p-0.5 md:absolute md:top-1/2 md:left-1/2 md:inline-flex md:-translate-x-1/2 md:-translate-y-1/2 dark:border-white/[0.08] dark:bg-white/[0.04]"
        >
          <div
            role="tablist"
            aria-label={t("onboarding.stepperAria")}
            ref={tabListRef}
            onKeyDown={roving.onKeyDown}
            className="flex h-full items-center gap-0.5"
          >
            {stepLabels.map((label, idx) => {
              const tabId = String(idx);
              const isCurrent = step === idx;
              const isDone = step > idx;
              return (
                <button
                  key={tabId}
                  type="button"
                  role="tab"
                  id={`qwitch-onboarding-tab-${tabId}`}
                  aria-selected={isCurrent}
                  aria-controls="qwitch-onboarding-panel"
                  data-tab-key={tabId}
                  tabIndex={roving.tabIndexFor(tabId)}
                  onClick={() => gotoStep(idx as WizardStep)}
                  className={`inline-flex h-6 items-center gap-1.5 rounded-full px-2.5 text-[11.5px] font-medium transition ${
                    isCurrent
                      ? "bg-white text-zinc-900 shadow-2xs dark:bg-zinc-800 dark:text-zinc-50"
                      : isDone
                        ? "text-emerald-700 hover:text-emerald-800 dark:text-emerald-400 dark:hover:text-emerald-300"
                        : "text-zinc-500 hover:text-zinc-900 dark:text-zinc-400 dark:hover:text-zinc-100"
                  }`}
                >
                  <span
                    className={`flex h-3.5 w-3.5 items-center justify-center rounded-full text-[9.5px] tabular-nums ${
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
          </div>
        </nav>

        {/* Right Controls: Language + Theme + Windows Controls */}
        <div className="flex items-center gap-1.5">
          <div
            role="group"
            aria-label={t("onboarding.languageAria")}
            className="inline-flex h-7 items-center rounded-lg border border-zinc-200/80 bg-zinc-100/80 p-0.5 dark:border-white/[0.08] dark:bg-zinc-900"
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
                className={`h-6 rounded-md px-2 text-[11px] font-medium transition ${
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
              className="inline-flex h-7 w-7 items-center justify-center rounded-lg border border-zinc-200/80 bg-white/90 text-zinc-600 transition hover:bg-zinc-100 hover:text-zinc-900 dark:border-white/[0.08] dark:bg-zinc-900 dark:text-zinc-300 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
            >
              {theme === "dark" ? (
                <Sun className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <Moon className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </button>
          )}
          {isTauriRuntime && isWindows && <WindowsWindowControls />}
        </div>
      </header>

      {/* Main Content Stage */}
      {loadingPlugins ? (
        <main className="relative z-10 flex min-h-0 flex-1 items-center justify-center gap-2 text-sm text-zinc-500">
          <Loader2 className="h-4 w-4 animate-spin" />
          <span>{t("common.loading")}</span>
        </main>
      ) : (
        <main ref={stageRef} className="relative z-10 flex min-h-0 flex-1 overflow-hidden">
          {/* Left Selection Stage: 固定头部 + 独立滚动内容区 */}
          <div
            id="qwitch-onboarding-panel"
            role="tabpanel"
            aria-labelledby={`qwitch-onboarding-tab-${step}`}
            className="flex min-w-0 flex-1 flex-col overflow-hidden"
          >
            {step === 0 ? (
              /* Step 0: 价值主张 + 预设起点 */
              <>
                <div
                  data-scene-root="head"
                  className="shrink-0 px-6 pt-6 sm:px-8"
                >
                  <div className="mx-auto flex max-w-3xl flex-col items-center text-center">
                    <div className="relative flex items-center justify-center">
                      <div
                        aria-hidden="true"
                        className="absolute h-18 w-18 rounded-full border border-emerald-500/20 bg-emerald-500/[0.05] dark:border-emerald-400/20"
                      />
                      <QwitchLogo size="md" />
                    </div>

                    <div className="mt-4 flex flex-wrap items-center justify-center gap-2">
                      <span className="badge badge-brand">{t("onboarding.badgeLocalFirst")}</span>
                      <span className="text-label-xs text-zinc-400 dark:text-zinc-500">
                        {t("onboarding.stepHint", { current: 1, total: 3 })}
                      </span>
                    </div>

                    <h1 className="mt-3 max-w-2xl text-[26px] font-semibold leading-[1.2] tracking-[-0.03em] text-zinc-900 dark:text-zinc-50">
                      {t("onboarding.welcomeTitle")}
                    </h1>
                    <p className="mt-2 max-w-xl text-meta leading-relaxed text-zinc-600 dark:text-zinc-400">
                      {t("onboarding.welcomeSubtitle")}
                    </p>
                  </div>
                </div>

                <div className="min-h-0 flex-1 overflow-y-auto px-6 pb-6 pt-5 sm:px-8">
                  <div data-scene-root="body" className="mx-auto max-w-3xl">
                    {/* 三点机制说明：本机加密 / 额度看板与容灾 / 事务式接入 */}
                    <div className="grid grid-cols-1 gap-x-6 gap-y-4 border-t border-zinc-200/70 pt-5 sm:grid-cols-3 sm:divide-x sm:divide-zinc-200/70 sm:dark:divide-white/[0.07] dark:border-white/[0.07]">
                      {(
                        [
                          {
                            icon: <Lock className="h-3.5 w-3.5" />,
                            title: t("onboarding.pillar.vaultTitle"),
                            desc: t("onboarding.pillar.vaultDesc"),
                          },
                          {
                            icon: <Gauge className="h-3.5 w-3.5" />,
                            title: t("onboarding.pillar.gatewayTitle"),
                            desc: t("onboarding.pillar.gatewayDesc"),
                          },
                          {
                            icon: <Plug className="h-3.5 w-3.5" />,
                            title: t("onboarding.pillar.wiringTitle"),
                            desc: t("onboarding.pillar.wiringDesc"),
                          },
                        ] as const
                      ).map((pillar, idx) => (
                        <div
                          key={pillar.title}
                          className={`flex items-start gap-2.5 ${
                            idx > 0 ? "sm:pl-5" : ""
                          }`}
                        >
                          <span className="mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-control bg-zinc-100 text-zinc-600 dark:bg-white/[0.06] dark:text-zinc-300">
                            {pillar.icon}
                          </span>
                          <div className="min-w-0">
                            <div className="card-title">{pillar.title}</div>
                            <p className="hint-text mt-1">{pillar.desc}</p>
                          </div>
                        </div>
                      ))}
                    </div>

                    {/* 预设起点 */}
                    <div className="mt-6">
                      <div className="flex flex-wrap items-end justify-between gap-2">
                        <div>
                          <h2 className="section-title tracking-[-0.02em]">
                            {t("onboarding.presetHeading")}
                          </h2>
                          <p className="hint-text mt-1">{t("onboarding.presetHint")}</p>
                        </div>
                      </div>

                      <div className="mt-3 grid grid-cols-1 gap-3 sm:grid-cols-2">
                        {presetCards.map((card) => {
                          const selected = activePreset === card.id;
                          const hasPreview = card.previewIds.length > 0;
                          return (
                            <div key={card.id} className="relative h-full">
                              <button
                                type="button"
                                aria-pressed={selected}
                                onClick={() => applyPreset(card.id, builtinEgress, builtinIngress)}
                                className={`group relative flex h-full w-full flex-col rounded-panel border p-4 text-left transition-[border-color,background-color,box-shadow] duration-150 ${
                                  selected
                                    ? "qwt-cut-tr border-emerald-500/70 bg-emerald-500/[0.04] shadow-sm dark:border-emerald-400/55 dark:bg-emerald-500/[0.08]"
                                    : "border-zinc-200/85 bg-white/85 hover:border-zinc-300 hover:bg-white dark:border-white/[0.08] dark:bg-zinc-900/50 dark:hover:border-white/[0.16] dark:hover:bg-zinc-900/80"
                                }`}
                              >
                                <div className="flex items-start justify-between gap-2">
                                  <div className="flex min-w-0 items-center gap-2.5">
                                    <span className="flex h-8 w-8 shrink-0 items-center justify-center rounded-control bg-zinc-100 dark:bg-white/[0.06]">
                                      {card.icon}
                                    </span>
                                    <span className="card-title truncate">{card.title}</span>
                                  </div>
                                  <div className="flex shrink-0 items-center gap-1.5">
                                    {card.badge && (
                                      <span className="badge badge-brand">{card.badge}</span>
                                    )}
                                    <span
                                      aria-hidden="true"
                                      className={`flex h-4.5 w-4.5 items-center justify-center rounded-full border transition-colors duration-150 ${
                                        selected
                                          ? "border-emerald-600 bg-emerald-600 text-white dark:border-emerald-500 dark:bg-emerald-500"
                                          : "border-zinc-300 dark:border-zinc-700"
                                      }`}
                                    >
                                      {selected && <Check className="h-3 w-3" strokeWidth={2.8} />}
                                    </span>
                                  </div>
                                </div>

                                <p className="mt-2.5 text-meta leading-relaxed text-zinc-500 dark:text-zinc-400">
                                  {card.desc}
                                </p>

                                {/* 预览区：无检测结果时给有意义的空态，而不是留一行空白 */}
                                <div className="mt-3.5 flex min-h-8 items-center gap-2 border-t border-zinc-100 pt-2.5 dark:border-white/[0.05]">
                                  {hasPreview ? (
                                    card.previewIds.map((id) =>
                                      card.id === "detected" ? (
                                        <AgentBrandIcon
                                          key={id}
                                          agentId={id as AgentIconKind}
                                          size="xs"
                                        />
                                      ) : (
                                        <ToolBrandIcon key={id} toolId={id} size="xs" />
                                      )
                                    )
                                  ) : (
                                    <>
                                      <Radar
                                        className="h-3.5 w-3.5 shrink-0 text-zinc-400 dark:text-zinc-500"
                                        aria-hidden="true"
                                      />
                                      <span className="text-label-xs leading-relaxed text-zinc-500 dark:text-zinc-400">
                                        {t("onboarding.preset.detectedEmpty")}
                                      </span>
                                    </>
                                  )}
                                </div>
                              </button>

                              {/* 错位互锁：品牌翡翠楔形嵌入卡片右上角的 45° 切口 */}
                              {selected && (
                                <span
                                  aria-hidden="true"
                                  className="pointer-events-none absolute right-0 top-0"
                                  style={{ ...WEDGE_TR, width: CUT, height: CUT }}
                                />
                              )}
                            </div>
                          );
                        })}
                      </div>
                    </div>
                  </div>
                </div>
              </>
            ) : (
              <>
                {/* 步骤头部：标题 + 计数 / 筛选控件，与内容区同一条动画编排 */}
                <div
                  data-scene-root="head"
                  className="shrink-0 border-b border-zinc-200/70 bg-[#FAFBFB] px-6 pt-4 pb-3.5 sm:px-8 dark:border-white/[0.07] dark:bg-[#090A0C]"
                >
                  <div className="mx-auto flex max-w-3xl flex-wrap items-end justify-between gap-3">
                    <div className="min-w-0">
                      <div className="flex items-center gap-2">
                        <span className="eyebrow">{stepLabels[step]}</span>
                        <span className="text-label-xs text-zinc-400 dark:text-zinc-500">
                          {t("onboarding.stepHint", { current: step + 1, total: 3 })}
                        </span>
                      </div>
                      <h1 className="mt-1.5 text-page font-semibold tracking-[-0.03em] text-zinc-900 dark:text-zinc-50">
                        {stepTitle}
                      </h1>
                      <p className="hint-text mt-1">{stepSubtitle}</p>
                    </div>

                    <div className="flex items-center gap-2.5">
                      <span className="text-label-xs tabular-nums text-zinc-500 dark:text-zinc-400">
                        {stepCountLabel}
                      </span>
                      {step === 1 && (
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
                      )}
                      <button
                        type="button"
                        onClick={() => {
                          if (step === 1) {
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
                          } else {
                            const allSelected = builtinIngress.every((p) =>
                              selectedIngress.has(p.id)
                            );
                            setSelectedIngress(
                              allSelected ? new Set() : new Set(builtinIngress.map((p) => p.id))
                            );
                          }
                        }}
                        className="text-label-xs font-medium text-emerald-700 hover:underline dark:text-emerald-400"
                      >
                        {step === 1
                          ? filteredEgress.every((p) => selectedEgress.has(p.id))
                            ? t("onboarding.clearVisible")
                            : t("onboarding.selectVisible")
                          : builtinIngress.every((p) => selectedIngress.has(p.id))
                            ? t("onboarding.clearVisible")
                            : t("onboarding.selectVisible")}
                      </button>
                    </div>
                  </div>
                </div>

                <div className="min-h-0 flex-1 overflow-y-auto px-6 py-4 sm:px-8">
                  <div data-scene-root="body" className="mx-auto max-w-3xl space-y-4">
                    {step === 1 ? (
                      (egressFilter === "all"
                        ? (() => {
                            const globalItems = filteredEgress.filter((p) =>
                              isInternationalEgress(p.id)
                            );
                            const chinaItems = filteredEgress.filter((p) => isChinaEgress(p.id));
                            const groups =
                              locale === "en"
                                ? [
                                    {
                                      key: "global",
                                      label: t("onboarding.filter.global"),
                                      items: globalItems,
                                    },
                                    {
                                      key: "china",
                                      label: t("onboarding.filter.china"),
                                      items: chinaItems,
                                    },
                                  ]
                                : [
                                    {
                                      key: "china",
                                      label: t("onboarding.filter.china"),
                                      items: chinaItems,
                                    },
                                    {
                                      key: "global",
                                      label: t("onboarding.filter.global"),
                                      items: globalItems,
                                    },
                                  ];
                            return groups.filter((g) => g.items.length > 0);
                          })()
                        : [{ key: egressFilter, label: null as string | null, items: filteredEgress }]
                      ).map((group) => (
                        <div key={group.key} className="space-y-1.5">
                          {group.label && (
                            <div className="flex items-center justify-between px-0.5">
                              <span className="eyebrow">{group.label}</span>
                              <span className="text-label-xs tabular-nums text-zinc-400 dark:text-zinc-500">
                                {group.items.filter((p) => selectedEgress.has(p.id)).length}/
                                {group.items.length}
                              </span>
                            </div>
                          )}
                          <div className="overflow-hidden rounded-xl border border-zinc-200/85 bg-white/90 shadow-2xs dark:border-white/[0.08] dark:bg-zinc-900/75">
                            <div className="grid grid-cols-1 sm:grid-cols-2">
                              {group.items.map((plugin, idx) => {
                                const isSelected = selectedEgress.has(plugin.id);
                                const brand = getToolBrandMeta(plugin.id);
                                const isLastRow =
                                  group.items.length % 2 === 0
                                    ? idx >= group.items.length - 2
                                    : idx === group.items.length - 1;
                                return (
                                  <button
                                    key={plugin.id}
                                    type="button"
                                    aria-pressed={isSelected}
                                    onClick={() => toggleEgress(plugin.id)}
                                    className={`group flex items-center gap-3 border-l-2 px-3.5 py-2.5 text-left transition-colors duration-150 sm:odd:border-r sm:odd:border-zinc-100 sm:dark:odd:border-white/[0.05] ${
                                      !isLastRow
                                        ? "border-b border-zinc-100 dark:border-white/[0.05]"
                                        : idx < group.items.length - 1
                                          ? "border-b border-zinc-100 sm:border-b-0 dark:border-white/[0.05]"
                                          : ""
                                    } ${
                                      isSelected
                                        ? "border-l-emerald-600 bg-emerald-500/[0.06] hover:bg-emerald-500/[0.09] dark:border-l-emerald-500 dark:bg-emerald-500/[0.1] dark:hover:bg-emerald-500/[0.14]"
                                        : "border-l-transparent hover:bg-zinc-50/90 dark:hover:bg-white/[0.03]"
                                    }`}
                                  >
                                    <ToolBrandIcon toolId={plugin.id} size="sm" />
                                    <div className="min-w-0 flex-1">
                                      <div className="flex items-center gap-1.5">
                                        <span className="truncate text-[13px] font-medium text-zinc-900 dark:text-zinc-50">
                                          {brand.name}
                                        </span>
                                        {plugin.id === "claude_sub" && (
                                          <span className="shrink-0 rounded bg-amber-500/12 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 dark:bg-amber-500/18 dark:text-amber-300">
                                            {t("onboarding.cap.compliance")}
                                          </span>
                                        )}
                                      </div>
                                      <p className="truncate text-[11px] text-zinc-500 dark:text-zinc-400">
                                        {brand.shortTagline || plugin.shortTagline}
                                      </p>
                                    </div>
                                    <span
                                      aria-hidden="true"
                                      className={`flex h-4.5 w-4.5 shrink-0 items-center justify-center rounded-full border transition-colors duration-150 ${
                                        isSelected
                                          ? "border-emerald-600 bg-emerald-600 text-white dark:border-emerald-500 dark:bg-emerald-500"
                                          : "border-zinc-300 bg-transparent dark:border-zinc-700"
                                      }`}
                                    >
                                      {isSelected && <Check className="h-3 w-3" strokeWidth={2.8} />}
                                    </span>
                                  </button>
                                );
                              })}
                            </div>
                          </div>
                        </div>
                      ))
                    ) : (
                      <div className="overflow-hidden rounded-xl border border-zinc-200/85 bg-white/90 shadow-2xs dark:border-white/[0.08] dark:bg-zinc-900/75">
                        <div className="grid grid-cols-1 sm:grid-cols-2">
                          {builtinIngress.map((plugin, idx) => {
                            const isSelected = selectedIngress.has(plugin.id);
                            const isDetected = detectedAgentIds.has(plugin.id);
                            const brand = getToolBrandMeta(plugin.id);
                            const displayName = getAgentDisplayName(plugin.id, brand.name);
                            const isLastRow =
                              builtinIngress.length % 2 === 0
                                ? idx >= builtinIngress.length - 2
                                : idx === builtinIngress.length - 1;
                            return (
                              <button
                                key={plugin.id}
                                type="button"
                                aria-pressed={isSelected}
                                onClick={() => toggleIngress(plugin.id)}
                                className={`group flex items-center gap-3 border-l-2 px-3.5 py-2.5 text-left transition-colors duration-150 sm:odd:border-r sm:odd:border-zinc-100 sm:dark:odd:border-white/[0.05] ${
                                  !isLastRow
                                    ? "border-b border-zinc-100 dark:border-white/[0.05]"
                                    : idx < builtinIngress.length - 1
                                      ? "border-b border-zinc-100 sm:border-b-0 dark:border-white/[0.05]"
                                      : ""
                                } ${
                                  isSelected
                                    ? "border-l-emerald-600 bg-emerald-500/[0.06] hover:bg-emerald-500/[0.09] dark:border-l-emerald-500 dark:bg-emerald-500/[0.1] dark:hover:bg-emerald-500/[0.14]"
                                    : "border-l-transparent hover:bg-zinc-50/90 dark:hover:bg-white/[0.03]"
                                }`}
                              >
                                <AgentBrandIcon agentId={plugin.id as AgentIconKind} size="sm" />
                                <div className="min-w-0 flex-1">
                                  <div className="flex items-center gap-1.5">
                                    <span className="truncate text-[13px] font-medium text-zinc-900 dark:text-zinc-50">
                                      {displayName}
                                    </span>
                                    {isDetected && (
                                      <span className="inline-flex shrink-0 items-center gap-1 rounded-full bg-emerald-500/12 px-1.5 py-0.5 text-[10px] font-medium text-emerald-700 dark:bg-emerald-500/18 dark:text-emerald-300">
                                        <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" />
                                        {t("onboarding.detectedBadge")}
                                      </span>
                                    )}
                                  </div>
                                  <p className="truncate text-[11px] text-zinc-500 dark:text-zinc-400">
                                    <span className="font-mono text-[10.5px] text-zinc-400 dark:text-zinc-500">
                                      {protocolLabel(plugin.wireProtocols[0])}
                                    </span>
                                    {(brand.shortTagline || plugin.shortTagline) && (
                                      <span> · {brand.shortTagline || plugin.shortTagline}</span>
                                    )}
                                  </p>
                                </div>
                                <span
                                  aria-hidden="true"
                                  className={`flex h-4.5 w-4.5 shrink-0 items-center justify-center rounded-full border transition-colors duration-150 ${
                                    isSelected
                                      ? "border-emerald-600 bg-emerald-600 text-white dark:border-emerald-500 dark:bg-emerald-500"
                                      : "border-zinc-300 bg-transparent dark:border-zinc-700"
                                  }`}
                                >
                                  {isSelected && <Check className="h-3 w-3" strokeWidth={2.8} />}
                                </span>
                              </button>
                            );
                          })}
                        </div>
                      </div>
                    )}

                    <div className="flex items-center gap-2 rounded-control border border-zinc-200/75 bg-white/75 px-3.5 py-2.5 text-label-xs text-zinc-600 dark:border-white/[0.07] dark:bg-white/[0.025] dark:text-zinc-400">
                      {step === 1 ? (
                        <KeyRound className="h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400" />
                      ) : (
                        <Compass className="h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400" />
                      )}
                      <span>
                        {step === 1
                          ? t("onboarding.apiAssetsNote")
                          : t("onboarding.pluginCenterNote")}
                      </span>
                    </div>
                  </div>
                </div>
              </>
            )}
          </div>

          {/* Right Living Local Topology Preview Rail —— 三步常驻 */}
          <aside className="hidden w-[340px] shrink-0 flex-col border-l border-zinc-200/75 bg-white lg:flex xl:w-[380px] dark:border-white/[0.07] dark:bg-zinc-950">
            <TopologyRail
              t={t}
              egressPlugins={builtinEgress}
              ingressPlugins={builtinIngress}
              selectedEgress={selectedEgress}
              selectedIngress={selectedIngress}
            />
          </aside>
        </main>
      )}

      {/* Narrow Window Selection Summary（lg 以下接管拓扑栏的可见性） */}
      {!loadingPlugins && (
        <div className="relative z-10 shrink-0 border-t border-zinc-200/75 bg-white px-4 py-2.5 lg:hidden dark:border-white/[0.08] dark:bg-zinc-950">
          <div className="flex items-center justify-between gap-3">
            <div className="flex min-w-0 items-center gap-2">
              <span className="eyebrow shrink-0">{t("onboarding.narrowSummaryTitle")}</span>
              <span
                role="img"
                aria-label={t("onboarding.egressCount", {
                  selected: selectedEgress.size,
                  total: builtinEgress.length,
                })}
                className="inline-flex shrink-0 items-center gap-1 rounded-md border border-zinc-200/80 px-1.5 py-0.5 text-label-xs tabular-nums text-zinc-600 dark:border-white/[0.08] dark:text-zinc-300"
              >
                <Globe2 className="h-3 w-3" aria-hidden="true" />
                {selectedEgress.size}/{builtinEgress.length}
              </span>
              <span
                role="img"
                aria-label={t("onboarding.ingressCount", {
                  selected: selectedIngress.size,
                  total: builtinIngress.length,
                })}
                className="inline-flex shrink-0 items-center gap-1 rounded-md border border-zinc-200/80 px-1.5 py-0.5 text-label-xs tabular-nums text-zinc-600 dark:border-white/[0.08] dark:text-zinc-300"
              >
                <Compass className="h-3 w-3" aria-hidden="true" />
                {selectedIngress.size}/{builtinIngress.length}
              </span>
            </div>
            <button
              type="button"
              onClick={() => setNarrowExpanded((prev) => !prev)}
              aria-expanded={narrowExpanded}
              className="btn btn-xs btn-ghost shrink-0 gap-1"
            >
              {t("onboarding.narrowSummaryToggle")}
              <ChevronDown
                className={`h-3 w-3 transition-transform duration-150 ${
                  narrowExpanded ? "rotate-180" : ""
                }`}
                aria-hidden="true"
              />
            </button>
          </div>

          {narrowExpanded && (
            <div className="mt-2.5 grid gap-3 sm:grid-cols-2">
              <div>
                <div className="eyebrow">{t("onboarding.topologyUpstreams")}</div>
                <div className="mt-1.5 flex flex-wrap gap-1.5">
                  {selectedEgressList.length === 0 ? (
                    <span className="text-label-xs text-zinc-400 dark:text-zinc-500">
                      {t("onboarding.topologyEmptyUpstreams")}
                    </span>
                  ) : (
                    selectedEgressList.map((p) => (
                      <TopoNode
                        key={p.id}
                        id={p.id}
                        kind="egress"
                        label={getToolBrandMeta(p.id).name}
                        active
                      />
                    ))
                  )}
                </div>
              </div>
              <div>
                <div className="eyebrow">{t("onboarding.topologyAgents")}</div>
                <div className="mt-1.5 flex flex-wrap gap-1.5">
                  {selectedIngressList.length === 0 ? (
                    <span className="text-label-xs text-zinc-400 dark:text-zinc-500">
                      {t("onboarding.topologyEmpty")}
                    </span>
                  ) : (
                    selectedIngressList.map((p) => (
                      <TopoNode
                        key={p.id}
                        id={p.id}
                        kind="ingress"
                        label={getAgentDisplayName(p.id, getToolBrandMeta(p.id).name)}
                        active
                      />
                    ))
                  )}
                </div>
              </div>
            </div>
          )}
        </div>
      )}

      {/* Bottom Navigation Dock：主次分明——跳过为幽灵态，继续 / 完成为品牌实心主按钮 */}
      <footer className="relative z-10 flex min-h-16 shrink-0 items-center justify-between gap-4 border-t border-zinc-200/75 bg-white px-5 dark:border-white/[0.08] dark:bg-zinc-950">
        <div className="flex min-w-0 items-center gap-3">
          <button
            type="button"
            onClick={handleSkip}
            disabled={saving}
            className="btn btn-sm btn-ghost shrink-0 font-normal text-zinc-500 hover:text-zinc-900 dark:text-zinc-400 dark:hover:text-zinc-100"
          >
            {t("onboarding.skip")}
          </button>
          {escHint && (
            <p role="status" aria-live="polite" className="hint-text truncate">
              {t("onboarding.skipHint")}
            </p>
          )}
          <span className="hidden text-label-xs tabular-nums text-zinc-500 sm:inline dark:text-zinc-400">
            {t("onboarding.summaryCount", {
              egress: selectedEgress.size,
              ingress: selectedIngress.size,
            })}
          </span>
        </div>

        <div className="flex shrink-0 items-center gap-2">
          {step > 0 && (
            <button
              type="button"
              onClick={() => gotoStep((step - 1) as WizardStep)}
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
              onClick={() => gotoStep((step + 1) as WizardStep)}
              className="btn btn-sm btn-primary gap-1.5 px-4"
            >
              {t("onboarding.continue")}
              <ArrowRight className="h-3.5 w-3.5" />
              <span className="font-mono text-[10px] opacity-70" aria-hidden="true">
                {shortcutHint}
              </span>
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
              {!saving && (
                <span className="font-mono text-[10px] opacity-70" aria-hidden="true">
                  {shortcutHint}
                </span>
              )}
            </button>
          )}
        </div>
      </footer>
    </section>
  );
}

/** 判断某个拓扑节点当前是否被选中（用于亮起 / 熄灭动画）。 */
function isTopoNodeActive(
  el: HTMLElement,
  selectedEgress: ReadonlySet<string>,
  selectedIngress: ReadonlySet<string>
): boolean {
  const id = el.dataset.topoNode;
  if (!id) return false;
  return el.dataset.topoKind === "ingress"
    ? selectedIngress.has(id)
    : selectedEgress.has(id);
}
