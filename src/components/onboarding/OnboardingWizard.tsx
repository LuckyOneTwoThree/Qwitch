import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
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
  Globe2,
  KeyRound,
  Loader2,
  Lock,
  Moon,
  ShieldCheck,
  Sun,
  Upload,
} from "lucide-react";
import {
  getPluginCatalog,
  loadPluginCatalog,
  setPluginCatalog,
} from "../../domain/pluginCatalog";
import { getAgentDisplayName, getToolBrandMeta } from "../../domain/toolRegistry";
import {
  getResolvedLocale,
  setGlobalLocale,
  useI18n,
  type LocalePreference,
  type MessageKey,
  type TranslationVars,
} from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import type { PluginItemDto } from "../../types/plugin";
import { AgentBrandIcon, type AgentIconKind } from "../AgentBrandIcon";
import { QwitchLogo, ToolBrandIcon } from "../ToolBrandIcon";
import { WindowsWindowControls } from "../WindowsWindowControls";
import { EASE, gsap, MOTION, prefersReducedMotion, useGSAP } from "../ui/gsap";
import { useRovingTablist } from "../ui/useRovingTablist";
import { useSlidingIndicator } from "../ui/useSlidingIndicator";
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
  onSelectLocale?: (locale: LocalePreference) => void;
  onRestoreBackup?: () => void;
  suspendShortcuts?: boolean;
  onComplete: () => void;
  onSkip: () => void;
  onToast?: (message: string, tone?: "success" | "error" | "warning" | "info") => void;
  gatewayAddr?: string;
}

type WizardStep = 0 | 1 | 2;
type EgressFilter = "all" | "global" | "china";
type Translate = (key: MessageKey, vars?: TranslationVars) => string;

/** 本机网关地址默认兜底：实际运行时由工作区 gateway 状态注入。 */
const DEFAULT_GATEWAY_ADDR = "127.0.0.1:8187";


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
 * 选择圈（Selection Mark）
 *
 * Step 0 的预设行与 Step 1/2 的工具行共用同一套「单选」视觉语言：
 * 未选 = 空心描边圈；选中 = 品牌实心圈 + 内嵌 Check 勾。
 * 状态不靠颜色单独表达——勾的形状本身就是可读的差异。
 * ------------------------------------------------------------------------- */
function SelectionMark({ active }: { active: boolean }) {
  return (
    <span
      aria-hidden="true"
      className={`flex h-4 w-4 shrink-0 items-center justify-center rounded-full border transition-colors duration-150 ${
        active
          ? "border-emerald-600 bg-emerald-600 text-white dark:border-emerald-500 dark:bg-emerald-500"
          : "border-zinc-300 bg-white/70 dark:border-zinc-600 dark:bg-zinc-900/60"
      }`}
    >
      {active && <Check className="h-2.5 w-2.5" strokeWidth={3.2} />}
    </span>
  );
}

/* ---------------------------------------------------------------------------
 * 拓扑节点
 *
 * 节点用真实品牌图标（订阅源走 ToolBrandIcon，Agent 走 AgentBrandIcon），
 * 不再是空心小圆点。选中态由「品牌描边 + 翡翠角标」表达，
 * 未选中由「灰度 + 透明度 + 无角标」表达——三者叠加，状态不只靠颜色。
 * ------------------------------------------------------------------------- */
function TopoNode({
  id,
  kind,
  label,
  active,
  detected = false,
}: {
  id: string;
  kind: "egress" | "ingress";
  label: string;
  active: boolean;
  detected?: boolean;
}) {
  return (
    <span
      data-topo-node={id}
      data-topo-kind={kind}
      title={label}
      aria-label={label}
      className={`relative inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-xl border transition-transform duration-150 ${
        active
          ? "border-zinc-200/85 bg-white shadow-2xs hover:-translate-y-0.5 dark:border-white/[0.1] dark:bg-zinc-900"
          : "border-zinc-200/60 bg-white/50 opacity-45 grayscale dark:border-white/[0.06] dark:bg-zinc-900/40"
      }`}
    >
      {kind === "egress" ? (
        <ToolBrandIcon toolId={id} size="sm" />
      ) : (
        <AgentBrandIcon agentId={id as AgentIconKind} size="sm" />
      )}
      {detected && (
        <span
          aria-hidden="true"
          className="absolute -top-0.5 -right-0.5 h-2 w-2 rounded-full bg-emerald-500 ring-2 ring-white dark:ring-zinc-900"
        />
      )}
    </span>
  );
}

/** 5 路贝塞尔汇流/分流导管：上方多节点汇入网关，网关再分流到下方多 Agent。 */
function TopologyConnector({
  link,
  activeCount,
}: {
  link: "upstream" | "agent";
  activeCount: number;
}) {
  const anchors = [28, 74, 120, 166, 212] as const;
  const litIndices: ReadonlyArray<number> =
    activeCount <= 0
      ? []
      : activeCount === 1
        ? [2]
        : activeCount === 2
          ? [1, 3]
          : activeCount === 3
            ? [1, 2, 3]
            : activeCount === 4
              ? [0, 1, 3, 4]
              : [0, 1, 2, 3, 4];

  return (
    <div data-topo-link={link} className="relative h-9 w-full select-none" aria-hidden="true">
      <svg
        viewBox="0 0 240 36"
        preserveAspectRatio="none"
        fill="none"
        className="h-full w-full overflow-visible"
      >
        {anchors.map((x, idx) => {
          const isLit = litIndices.includes(idx);
          const d =
            link === "upstream"
              ? `M ${x} 0 C ${x} 20, 120 16, 120 36`
              : `M 120 0 C 120 20, ${x} 16, ${x} 36`;
          return (
            <g key={x}>
              <path
                d={d}
                stroke="currentColor"
                strokeWidth={isLit ? 1.5 : 1}
                className={
                  isLit
                    ? "text-emerald-500/30 dark:text-emerald-400/30"
                    : "text-zinc-200/80 dark:text-white/[0.07]"
                }
              />
              {isLit && (
                <path
                  d={d}
                  stroke="currentColor"
                  strokeWidth={1.75}
                  strokeLinecap="round"
                  strokeDasharray="4 20"
                  className="qw-topo-flow text-emerald-500/85 dark:text-emerald-400/85"
                />
              )}
            </g>
          );
        })}
      </svg>
    </div>
  );
}

function TopologyRail({
  t,
  egressPlugins,
  ingressPlugins,
  selectedEgress,
  selectedIngress,
  detectedAgentIds,
  activeStep = 0,
  gatewayAddr = DEFAULT_GATEWAY_ADDR,
}: {
  t: Translate;
  egressPlugins: PluginItemDto[];
  ingressPlugins: PluginItemDto[];
  selectedEgress: ReadonlySet<string>;
  selectedIngress: ReadonlySet<string>;
  detectedAgentIds: ReadonlySet<string>;
  activeStep?: WizardStep;
  gatewayAddr?: string;
}) {
  const selectedEgressList = egressPlugins.filter((p) => selectedEgress.has(p.id));
  const selectedIngressList = ingressPlugins.filter((p) => selectedIngress.has(p.id));

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-zinc-50/60 px-5 py-5 dark:bg-zinc-950/70">
      <div className="flex items-center justify-between gap-2">
        <span className="text-[13px] font-semibold tracking-tight text-zinc-900 dark:text-zinc-100">
          {t("onboarding.topologyTitle")}
        </span>
        <span className="shrink-0 rounded-full bg-emerald-500/12 px-2 py-0.5 font-mono text-[10.5px] font-medium text-emerald-700 dark:bg-emerald-500/18 dark:text-emerald-300">
          {gatewayAddr}
        </span>
      </div>
      <p className="mt-1 text-label-xs text-zinc-500 dark:text-zinc-400">
        {t("onboarding.topologyHint")}
      </p>

      <div className="mt-4 min-h-0 flex-1 overflow-y-auto pr-0.5">
        {/* 上游：订阅与资产（纯图标矩阵，最多展示 8 个 + 溢出计数） */}
        <div
          className={`rounded-xl border bg-white/85 p-3.5 transition-[border-color,box-shadow,background-color] duration-300 dark:bg-white/[0.025] ${
            activeStep === 1
              ? "border-emerald-500/45 shadow-[0_4px_18px_-8px_rgba(16,185,129,0.28)] dark:border-emerald-400/40"
              : "border-zinc-200/80 shadow-2xs dark:border-white/[0.07]"
          }`}
        >
          <div className="flex items-center justify-between text-label-xs text-zinc-500 dark:text-zinc-400">
            <span>{t("onboarding.topologyUpstreams")}</span>
            <span className="font-medium tabular-nums text-zinc-700 dark:text-zinc-300">
              {selectedEgressList.length}/{egressPlugins.length}
            </span>
          </div>
          <div className="mt-2.5 flex flex-wrap items-center gap-2">
            {egressPlugins.length === 0 || selectedEgressList.length === 0 ? (
              <span className="text-label-xs text-zinc-400 dark:text-zinc-500">
                {t("onboarding.topologyEmptyUpstreams")}
              </span>
            ) : (
              <>
                {selectedEgressList.slice(0, 8).map((p) => (
                  <TopoNode
                    key={p.id}
                    id={p.id}
                    kind="egress"
                    label={getToolBrandMeta(p.id).name}
                    active
                  />
                ))}
                {selectedEgressList.length > 8 && (
                  <span className="inline-flex h-9 w-9 items-center justify-center rounded-xl border border-zinc-200/80 bg-zinc-100/80 text-[11px] font-semibold tabular-nums text-zinc-600 dark:border-white/[0.08] dark:bg-white/[0.06] dark:text-zinc-300">
                    +{selectedEgressList.length - 8}
                  </span>
                )}
                <span
                  title={t("onboarding.topologyApiPresets")}
                  aria-label={t("onboarding.topologyApiPresets")}
                  className="inline-flex h-9 w-9 items-center justify-center rounded-xl border border-dashed border-zinc-300/90 text-zinc-400 dark:border-white/[0.12] dark:text-zinc-500"
                >
                  <KeyRound className="h-3.5 w-3.5" aria-hidden="true" />
                </span>
              </>
            )}
          </div>
        </div>

        <TopologyConnector link="upstream" activeCount={selectedEgressList.length} />

        {/* 中枢：本机网关（带上下物理汇流/分流端口点） */}
        <div className="relative rounded-xl border border-emerald-500/35 bg-gradient-to-br from-emerald-500/[0.08] via-teal-500/[0.04] to-transparent p-3.5 shadow-[0_2px_12px_-6px_rgba(16,185,129,0.25)] dark:border-emerald-400/30 dark:from-emerald-500/[0.12]">
          <span
            aria-hidden="true"
            className="absolute -top-1 left-1/2 h-2 w-2 -translate-x-1/2 rounded-full bg-emerald-500 ring-2 ring-zinc-50 dark:ring-zinc-950"
          />
          <span
            aria-hidden="true"
            className="absolute -bottom-1 left-1/2 h-2 w-2 -translate-x-1/2 rounded-full bg-emerald-500 ring-2 ring-zinc-50 dark:ring-zinc-950"
          />
          <div className="flex items-center gap-3">
            <span
              className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-emerald-600 text-white shadow-2xs dark:bg-emerald-500 dark:text-zinc-950"
              aria-hidden="true"
            >
              <ShieldCheck className="h-4 w-4" />
            </span>
            <div className="min-w-0 flex-1">
              <div className="truncate text-[13px] font-semibold text-zinc-900 dark:text-zinc-50">
                {t("onboarding.topologyCore")}
              </div>
              <div className="truncate font-mono text-[10.5px] text-emerald-700 dark:text-emerald-300">
                AES-256-GCM · 3-Protocol IR
              </div>
            </div>
          </div>
        </div>

        <TopologyConnector link="agent" activeCount={selectedIngressList.length} />

        {/* 下游：已接入的 Agent（纯图标矩阵，最多展示 8 个 + 溢出计数） */}
        <div
          className={`rounded-xl border bg-white/85 p-3.5 transition-[border-color,box-shadow,background-color] duration-300 dark:bg-white/[0.025] ${
            activeStep === 2
              ? "border-emerald-500/45 shadow-[0_4px_18px_-8px_rgba(16,185,129,0.28)] dark:border-emerald-400/40"
              : "border-zinc-200/80 shadow-2xs dark:border-white/[0.07]"
          }`}
        >
          <div className="flex items-center justify-between text-label-xs text-zinc-500 dark:text-zinc-400">
            <span>{t("onboarding.topologyAgents")}</span>
            <span className="font-medium tabular-nums text-zinc-700 dark:text-zinc-300">
              {selectedIngressList.length}/{ingressPlugins.length}
            </span>
          </div>
          <div className="mt-2.5 flex flex-wrap items-center gap-2">
            {ingressPlugins.length === 0 || selectedIngressList.length === 0 ? (
              <span className="text-label-xs text-zinc-400 dark:text-zinc-500">
                {t("onboarding.topologyEmpty")}
              </span>
            ) : (
              <>
                {selectedIngressList.slice(0, 8).map((p) => (
                  <TopoNode
                    key={p.id}
                    id={p.id}
                    kind="ingress"
                    label={getAgentDisplayName(p.id, getToolBrandMeta(p.id).name)}
                    active
                    detected={detectedAgentIds.has(p.id)}
                  />
                ))}
                {selectedIngressList.length > 8 && (
                  <span className="inline-flex h-9 w-9 items-center justify-center rounded-xl border border-zinc-200/80 bg-zinc-100/80 text-[11px] font-semibold tabular-nums text-zinc-600 dark:border-white/[0.08] dark:bg-white/[0.06] dark:text-zinc-300">
                    +{selectedIngressList.length - 8}
                  </span>
                )}
              </>
            )}
          </div>
        </div>
      </div>

      <div className="mt-4 flex items-start gap-2 border-t border-zinc-200/70 pt-3.5 text-label-xs leading-relaxed text-zinc-500 dark:border-white/[0.07] dark:text-zinc-400">
        <Lock className="mt-0.5 h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400" aria-hidden="true" />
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
  onSelectLocale,
  onRestoreBackup,
  suspendShortcuts = false,
  onComplete,
  onSkip,
  onToast,
  gatewayAddr = DEFAULT_GATEWAY_ADDR,
}: OnboardingWizardProps) {
  const { t } = useI18n();
  const locale = getResolvedLocale();

  const detectedAgentIdsRef = useRef(detectedAgentIds);
  detectedAgentIdsRef.current = detectedAgentIds;
  const isMac = useMemo(() => isMacPlatform(), []);
  const isWindows = useMemo(() => isWindowsPlatform(), []);

  const [step, setStep] = useState<WizardStep>(0);
  const [pendingStep, setPendingStep] = useState<WizardStep | null>(null);
  const visualStep: WizardStep = pendingStep ?? step;
  const [plugins, setPlugins] = useState<PluginItemDto[]>([]);
  const [loadingPlugins, setLoadingPlugins] = useState(false);
  const [loadError, setLoadError] = useState(false);
  const [loadRetryNonce, setLoadRetryNonce] = useState(0);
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
    if (e.button !== 0 || e.detail >= 2 || isInteractiveTarget(e.target) || !isTauriRuntime) return;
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

  const onHeaderDoubleClick = (e: ReactMouseEvent<HTMLElement>) => {
    if (isInteractiveTarget(e.target) || !isTauriRuntime) return;
    void (async () => {
      try {
        const win = getCurrentWindow();
        if (await win.isMaximized()) {
          await win.unmaximize();
        } else {
          await win.maximize();
        }
      } catch {
        /* ignore */
      }
    })();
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

  /** Step 1 的工具行数据：品牌元信息（文案与图标都来自单一真相源）。 */
  const egressRows = useMemo(
    () =>
      builtinEgress.map((p) => ({
        plugin: p,
        brand: getToolBrandMeta(p.id),
      })),
    [builtinEgress]
  );

  /** Step 2 的 Agent 行数据：展示名 + 品牌元信息。 */
  const ingressRows = useMemo(
    () =>
      builtinIngress.map((p) => {
        const brand = getToolBrandMeta(p.id);
        return {
          plugin: p,
          brand,
          displayName: getAgentDisplayName(p.id, brand.name),
        };
      }),
    [builtinIngress]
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
      const next = computePresetSelection(
        preset,
        egressList,
        ingressList,
        detectedAgentIdsRef.current
      );
      setSelectedEgress(next.egress);
      setSelectedIngress(next.ingress);
    },
    []
  );

  useEffect(() => {
    if (!open) return;
    setStep(0);
    setPendingStep(null);
    hasEnteredRef.current = false;
    setEgressFilter("all");
    setNarrowExpanded(false);
    setEscHint(false);
    let cancelled = false;

    const hydrate = async () => {
      setLoadingPlugins(true);
      setLoadError(false);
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
        if (!cancelled) {
          setPlugins([]);
          setLoadError(true);
        }
      } finally {
        if (!cancelled) setLoadingPlugins(false);
      }
    };

    void hydrate();
    return () => {
      cancelled = true;
    };
  }, [open, isTauriRuntime, applyPreset, loadRetryNonce]);

  const cannotProceed =
    loadingPlugins || loadError || (isTauriRuntime && plugins.length === 0);

  const handleSkip = useCallback(() => {
    markOnboardingCompleted();
    onSkip();
  }, [onSkip]);

  const handleFinish = useCallback(async () => {
    if (saving || cannotProceed) return;
    setSaving(true);
    // 记录已生效的插件变更及其逆操作；中途失败时按逆序回滚，避免留下半套启用状态。
    const rollbackOps: Array<() => Promise<unknown>> = [];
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
            rollbackOps.push(async () => {
              if (p.added) {
                // 原本是「已添加但停用」：add_plugin_cmd 会把 enabled 也置 true，回滚需恢复停用。
                await invoke("toggle_plugin_cmd", { pluginId: p.id, enabled: false });
              } else {
                await invoke("remove_plugin_cmd", { pluginId: p.id });
              }
            });
          } else if (!shouldBeActive && currentlyActive) {
            latest = await invoke<PluginItemDto[]>("remove_plugin_cmd", {
              pluginId: p.id,
            });
            rollbackOps.push(async () => {
              await invoke("add_plugin_cmd", { pluginId: p.id });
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
      for (let i = rollbackOps.length - 1; i >= 0; i -= 1) {
        try {
          await rollbackOps[i]();
        } catch {
          // 回滚尽力而为；单步失败不阻断其余回滚，最终仍从后端回读真实状态
        }
      }
      if (rollbackOps.length > 0 && isTauriRuntime) {
        try {
          const refreshed = await invoke<PluginItemDto[]>("list_plugins_cmd");
          setPlugins(refreshed);
          setPluginCatalog(refreshed);
        } catch {
          // 回读失败时保持现状，错误提示照常展示
        }
      }
      const message = localizeBackendError(err instanceof Error ? err.message : String(err));
      onToast?.(message, "error");
    } finally {
      setSaving(false);
    }
  }, [saving, cannotProceed, selectedEgress, selectedIngress, isTauriRuntime, plugins, onToast, t, onComplete]);

  /* -------------------------------------------------------------------------
   * 步骤切换编排
   *
   * 头部（标题 + 计数 / 筛选控件）与内容区挂在同一套 GSAP 水平方向性编排里：
   * 前进时旧内容向左轻滑退场、新内容自右向左进场；后退时方向镜像翻转。
   * 顶部步骤指示器通过 pendingStep 零延迟滑动，消除等待退场的滞后感；
   * 退场 onComplete 不清空内联样式，避免新旧节点交接时出现 1 帧回闪。
   * 只动 transform / opacity，单次交互 ≤ 420ms。
   * ---------------------------------------------------------------------- */
  const stageRef = useRef<HTMLDivElement>(null);
  const directionRef = useRef<1 | -1>(1);
  const hasEnteredRef = useRef(false);
  const transitionRef = useRef<ReturnType<typeof gsap.to> | null>(null);

  useEffect(() => {
    return () => {
      transitionRef.current?.kill();
      transitionRef.current = null;
    };
  }, []);

  const gotoStep = useCallback(
    (next: WizardStep) => {
      setEscHint(false);
      if (next === visualStep) return;

      const root = stageRef.current;
      const scenes = root
        ? Array.from(root.querySelectorAll<HTMLElement>("[data-scene-root]"))
        : [];

      if (next === step && pendingStep !== null) {
        transitionRef.current?.kill();
        transitionRef.current = null;
        setPendingStep(null);
        if (scenes.length > 0) {
          gsap.to(scenes, {
            opacity: 1,
            x: 0,
            duration: 0.14,
            ease: EASE.outFast,
            overwrite: "auto",
            clearProps: "transform,opacity",
          });
        }
        return;
      }

      directionRef.current = next > step ? 1 : -1;

      if (scenes.length === 0 || prefersReducedMotion()) {
        setPendingStep(null);
        setStep(next);
        return;
      }

      setPendingStep(next);
      transitionRef.current?.kill();
      transitionRef.current = gsap.to(scenes, {
        opacity: 0,
        x: directionRef.current > 0 ? -20 : 20,
        duration: 0.13,
        ease: "power2.in",
        overwrite: "auto",
        onComplete: () => {
          transitionRef.current = null;
          setPendingStep(null);
          setStep(next);
        },
      });
    },
    [step, visualStep, pendingStep]
  );

  /** 进场：首次挂载垂直轻落；步骤切换使用水平视差 + 行微错落。 */
  useGSAP(
    () => {
      if (loadingPlugins) return;
      const root = stageRef.current;
      if (!root) return;
      const head = root.querySelector<HTMLElement>('[data-scene-root="head"]');
      const body = root.querySelector<HTMLElement>('[data-scene-root="body"]');
      const targets = [head, body].filter((el): el is HTMLElement => Boolean(el));
      if (targets.length === 0) return;

      const items = Array.from(root.querySelectorAll<HTMLElement>("[data-step-item]")).slice(0, 8);

      if (prefersReducedMotion()) {
        gsap.set(targets, { opacity: 1, x: 0, y: 0 });
        if (items.length > 0) gsap.set(items, { x: 0, y: 0 });
        hasEnteredRef.current = true;
        return;
      }

      if (!hasEnteredRef.current) {
        hasEnteredRef.current = true;
        const timeline = gsap.timeline();
        timeline.fromTo(
          targets,
          { opacity: 0, y: 10 },
          {
            opacity: 1,
            y: 0,
            duration: 0.28,
            ease: EASE.soft,
            stagger: 0.04,
            overwrite: "auto",
            clearProps: "transform,opacity",
          }
        );
        if (items.length > 0) {
          timeline.fromTo(
            items,
            { y: 8 },
            {
              y: 0,
              duration: 0.24,
              ease: EASE.soft,
              stagger: 0.025,
              overwrite: "auto",
              clearProps: "transform",
            },
            0.04
          );
        }
        return;
      }

      const dir = directionRef.current;
      const timeline = gsap.timeline();
      if (head) {
        timeline.fromTo(
          head,
          { opacity: 0, x: dir * 20 },
          {
            opacity: 1,
            x: 0,
            duration: 0.26,
            ease: EASE.soft,
            overwrite: "auto",
            clearProps: "transform,opacity",
          },
          0
        );
      }
      if (body) {
        timeline.fromTo(
          body,
          { opacity: 0, x: dir * 30 },
          {
            opacity: 1,
            x: 0,
            duration: 0.28,
            ease: EASE.soft,
            overwrite: "auto",
            clearProps: "transform,opacity",
          },
          0.03
        );
      }
      if (items.length > 0) {
        timeline.fromTo(
          items,
          { x: dir * 10 },
          {
            x: 0,
            duration: 0.24,
            ease: EASE.soft,
            stagger: 0.018,
            overwrite: "auto",
            clearProps: "transform",
          },
          0.04
        );
      }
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
    if (!open || suspendShortcuts) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return;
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
        if (cannotProceed) return;
        if (step < 2) {
          gotoStep((step + 1) as WizardStep);
        } else if (!saving) {
          void handleFinish();
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, suspendShortcuts, step, saving, cannotProceed, handleFinish, gotoStep, onToast, t]);

  const tabListRef = useRef<HTMLDivElement>(null);
  const roving = useRovingTablist(
    ["0", "1", "2"],
    String(visualStep),
    (id) => gotoStep(Number(id) as WizardStep),
    tabListRef
  );
  const stepperIndicator = useSlidingIndicator(
    tabListRef,
    String(visualStep),
    `${locale}:${visualStep}`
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

  /* ---------------------------------------------------------------------------
   * Step 0 的起点预设：2x2 舒展双层卡片（零截断）。
   * ------------------------------------------------------------------------- */
  const detectedIds = Array.from(detectedAgentIds);
  const detectedLead = detectedIds[0];

  const presetRows: Array<{
    id: OnboardingPresetId;
    title: string;
    subtitle: string;
    lead: ReactNode;
    previewKind: "tool" | "agent";
    previewIds: readonly string[];
    badge?: string;
  }> = [
    {
      id: "global",
      title: t("onboarding.preset.globalTitle"),
      subtitle: t("onboarding.preset.globalShort"),
      lead: <ToolBrandIcon toolId="codex_sub" size="xs" />,
      previewKind: "tool",
      previewIds: INTERNATIONAL_EGRESS_IDS.filter((id) => id !== "codex_sub").slice(0, 4),
      badge: locale === "en" ? t("onboarding.recommended") : undefined,
    },
    {
      id: "china",
      title: t("onboarding.preset.chinaTitle"),
      subtitle: t("onboarding.preset.chinaShort"),
      lead: <ToolBrandIcon toolId="trae_cn" size="xs" />,
      previewKind: "tool",
      previewIds: CHINA_EGRESS_IDS.filter((id) => id !== "trae_cn").slice(0, 4),
      badge: locale !== "en" ? t("onboarding.recommended") : undefined,
    },
    {
      id: "detected",
      title: t("onboarding.preset.detectedTitle"),
      subtitle:
        detectedAgentIds.size > 0
          ? t("onboarding.preset.detectedShort")
          : t("onboarding.preset.detectedEmpty"),
      lead: detectedLead ? (
        <AgentBrandIcon agentId={detectedLead as AgentIconKind} size="xs" />
      ) : (
        <QwitchLogo size="sm" />
      ),
      previewKind: "agent",
      previewIds: detectedIds.slice(1, 5),
      badge:
        detectedAgentIds.size > 0
          ? t("onboarding.detectedCountBadge", { count: detectedAgentIds.size })
          : undefined,
    },
    {
      id: "all",
      title: t("onboarding.preset.allTitle"),
      subtitle: t("onboarding.preset.allShort"),
      lead: <QwitchLogo size="sm" />,
      previewKind: "tool",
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
      {/* Subtle architectural dot-grid + horizon emerald glow */}
      <div
        aria-hidden="true"
        className="pointer-events-none absolute inset-0 opacity-[0.28] dark:opacity-[0.14]"
        style={{
          backgroundImage:
            "radial-gradient(circle at 1px 1px, rgb(148 163 184 / 0.35) 1px, transparent 0)",
          backgroundSize: "24px 24px",
        }}
      />
      <div
        aria-hidden="true"
        className="pointer-events-none absolute -top-40 left-1/2 h-[420px] w-[860px] -translate-x-1/2 opacity-[0.42] dark:opacity-[0.2]"
        style={{
          backgroundImage:
            "radial-gradient(ellipse 50% 50% at 50% 50%, rgb(16 185 129 / 0.3), rgb(45 212 191 / 0.1) 45%, transparent 72%)",
        }}
      />

      {/* Borderless Native Window Header */}
      <header
        onMouseDown={onHeaderMouseDown}
        onDoubleClick={onHeaderDoubleClick}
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
            className="relative flex h-full items-center gap-0.5"
          >
            {stepperIndicator.ready && (
              <span
                aria-hidden="true"
                className="pointer-events-none absolute top-0 bottom-0 left-0 rounded-full bg-white shadow-2xs transition-transform duration-[260ms] ease-[cubic-bezier(0.22,1,0.36,1)] dark:bg-zinc-800"
                style={{
                  width: stepperIndicator.width,
                  transform: `translate3d(${stepperIndicator.left}px, 0, 0)`,
                }}
              />
            )}
            {stepLabels.map((label, idx) => {
              const tabId = String(idx);
              const isCurrent = visualStep === idx;
              const isDone = visualStep > idx;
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
                  className={`relative z-10 inline-flex h-6 items-center gap-1.5 rounded-full px-2.5 text-[11.5px] font-medium transition-colors duration-150 ${
                    isCurrent
                      ? stepperIndicator.ready
                        ? "text-zinc-900 dark:text-zinc-50"
                        : "bg-white text-zinc-900 shadow-2xs dark:bg-zinc-800 dark:text-zinc-50"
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
                ["zh-CN", t("onboarding.langZhCNShort")],
                ["zh-TW", t("onboarding.langZhTWShort")],
              ] as const
            ).map(([loc, label]) => (
              <button
                key={loc}
                type="button"
                aria-pressed={locale === loc}
                onClick={() => {
                  if (onSelectLocale) {
                    onSelectLocale(loc);
                  } else {
                    setGlobalLocale(loc);
                  }
                }}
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
              /* Step 0: 价值主张 + 舒展 2×2 起点预设（垂直居中，零截断） */
              <div key="step-0" className="min-h-0 flex-1 overflow-y-auto px-7 py-8 sm:px-10">
                <div className="mx-auto flex min-h-full max-w-2xl flex-col justify-center">
                  <div data-scene-root="head">
                    <h1 className="text-[26px] font-semibold leading-[1.2] tracking-[-0.035em] text-zinc-900 sm:text-[30px] dark:text-zinc-50">
                      {t("onboarding.welcomeTitle")}
                    </h1>
                    <p className="mt-2.5 max-w-[54ch] text-[13.5px] leading-[1.6] text-zinc-500 dark:text-zinc-400">
                      {t("onboarding.welcomeSubtitle")}
                    </p>
                  </div>

                  <div data-scene-root="body" className="mt-7">
                    <div className="flex items-baseline justify-between gap-3">
                      <h2 className="text-[13px] font-semibold tracking-[-0.015em] text-zinc-800 dark:text-zinc-200">
                        {t("onboarding.presetHeading")}
                      </h2>
                      <span className="text-label-xs text-zinc-400 dark:text-zinc-500">
                        {t("onboarding.presetHint")}
                      </span>
                    </div>

                    <div className="mt-3 grid grid-cols-1 gap-3 sm:grid-cols-2">
                      {presetRows.map((row) => {
                        const selected = activePreset === row.id;
                        return (
                          <button
                            key={row.id}
                            type="button"
                            data-step-item=""
                            aria-pressed={selected}
                            onClick={() => applyPreset(row.id, builtinEgress, builtinIngress)}
                            className={`flex h-full w-full flex-col justify-between rounded-xl border p-4 text-left transition-[border-color,background-color,box-shadow] duration-150 ${
                              selected
                                ? "border-emerald-500/75 bg-emerald-500/[0.04] shadow-[0_4px_16px_-6px_rgba(16,185,129,0.22)] dark:border-emerald-400/60 dark:bg-emerald-500/[0.09]"
                                : "border-zinc-200/85 bg-white/90 hover:border-zinc-300 hover:bg-white dark:border-white/[0.08] dark:bg-zinc-900/60 dark:hover:border-white/[0.16] dark:hover:bg-zinc-900/90"
                            }`}
                          >
                            <div>
                              <div className="flex items-start justify-between gap-2">
                                <div className="flex min-w-0 items-center gap-2">
                                  <SelectionMark active={selected} />
                                  <span className="text-[13.5px] font-semibold leading-snug text-zinc-900 dark:text-zinc-50">
                                    {row.title}
                                  </span>
                                </div>
                                {row.badge && (
                                  <span className="badge badge-brand shrink-0">{row.badge}</span>
                                )}
                              </div>
                              <p className="mt-2 text-[12px] leading-[1.55] text-zinc-500 dark:text-zinc-400">
                                {row.subtitle}
                              </p>
                            </div>

                            <div className="mt-3.5 flex items-center gap-1.5 border-t border-zinc-100/90 pt-2.5 dark:border-white/[0.06]">
                              <span className="flex h-5 w-5 shrink-0 items-center justify-center">
                                {row.lead}
                              </span>
                              {row.previewIds.map((id) =>
                                row.previewKind === "agent" ? (
                                  <AgentBrandIcon
                                    key={id}
                                    agentId={id as AgentIconKind}
                                    size="xs"
                                  />
                                ) : (
                                  <ToolBrandIcon key={id} toolId={id} size="xs" />
                                )
                              )}
                            </div>
                          </button>
                        );
                      })}
                    </div>

                    {onRestoreBackup && (
                      <button
                        type="button"
                        onClick={onRestoreBackup}
                        className="group mt-4 flex w-full items-center justify-between gap-3 rounded-xl border border-dashed border-zinc-200/90 bg-white/60 px-4 py-3 text-left transition-[border-color,background-color] duration-150 hover:border-emerald-500/45 hover:bg-emerald-500/[0.03] dark:border-white/[0.1] dark:bg-white/[0.02] dark:hover:border-emerald-400/40 dark:hover:bg-emerald-500/[0.06]"
                      >
                        <div className="flex min-w-0 items-center gap-3">
                          <span className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-zinc-100 text-zinc-600 transition-colors group-hover:bg-emerald-500/12 group-hover:text-emerald-700 dark:bg-white/[0.06] dark:text-zinc-300 dark:group-hover:bg-emerald-500/18 dark:group-hover:text-emerald-300">
                            <Upload className="h-4 w-4" aria-hidden="true" />
                          </span>
                          <div className="min-w-0">
                            <div className="text-[12.5px] font-medium text-zinc-800 dark:text-zinc-100">
                              {t("onboarding.migrateTitle")}
                            </div>
                            <div className="truncate text-[11.5px] text-zinc-500 dark:text-zinc-400">
                              {t("onboarding.migrateDesc")}
                            </div>
                          </div>
                        </div>
                        <span className="inline-flex shrink-0 items-center gap-1 text-[12px] font-medium text-emerald-700 dark:text-emerald-400">
                          {t("onboarding.migrateAction")}
                          <ArrowRight
                            className="h-3.5 w-3.5 transition-transform duration-150 group-hover:translate-x-0.5"
                            aria-hidden="true"
                          />
                        </span>
                      </button>
                    )}
                  </div>
                </div>
              </div>
            ) : (
              <div key={`step-${step}`} className="flex min-h-0 flex-1 flex-col overflow-hidden">
                {/* 步骤头部：标题 + 计数 / 搜索 / 筛选控件 */}
                <div
                  data-scene-root="head"
                  className="shrink-0 border-b border-zinc-200/70 bg-[#FAFBFB] px-6 pt-3.5 pb-3 sm:px-8 dark:border-white/[0.07] dark:bg-[#090A0C]"
                >
                  <div className="mx-auto max-w-3xl">
                    <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-2">
                      <div className="flex min-w-0 items-baseline gap-2.5">
                        <h1 className="min-w-0 truncate text-page font-semibold tracking-[-0.03em] text-zinc-900 dark:text-zinc-50">
                          {stepTitle}
                        </h1>
                        <span className="shrink-0 text-label-xs tabular-nums text-zinc-500 dark:text-zinc-400">
                          {stepCountLabel}
                        </span>
                      </div>

                      <div className="flex items-center gap-2">
                        {step === 1 && (
                          <div className="flex items-center gap-1">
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
                                aria-pressed={egressFilter === id}
                                onClick={() => setEgressFilter(id)}
                                className={`chip chip-outline ${
                                  egressFilter === id ? "chip-active" : ""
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
                          className="shrink-0 text-label-xs font-medium text-emerald-700 hover:underline dark:text-emerald-400"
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

                    <p className="hint-text mt-1 truncate" title={stepSubtitle}>
                      {stepSubtitle}
                    </p>
                  </div>
                </div>

                <div className="min-h-0 flex-1 overflow-y-auto px-6 py-4 sm:px-8">
                  <div data-scene-root="body" className="mx-auto max-w-3xl space-y-4">
                    {step === 1 ? (
                      (() => {
                        const groups =
                          egressFilter === "all"
                            ? locale === "en"
                              ? [
                                  {
                                    key: "global",
                                    label: t("onboarding.filter.global"),
                                    rows: egressRows.filter((r) => isInternationalEgress(r.plugin.id)),
                                  },
                                  {
                                    key: "china",
                                    label: t("onboarding.filter.china"),
                                    rows: egressRows.filter((r) => isChinaEgress(r.plugin.id)),
                                  },
                                ]
                              : [
                                  {
                                    key: "china",
                                    label: t("onboarding.filter.china"),
                                    rows: egressRows.filter((r) => isChinaEgress(r.plugin.id)),
                                  },
                                  {
                                    key: "global",
                                    label: t("onboarding.filter.global"),
                                    rows: egressRows.filter((r) => isInternationalEgress(r.plugin.id)),
                                  },
                                ]
                            : [
                                {
                                  key: egressFilter,
                                  label:
                                    egressFilter === "global"
                                      ? t("onboarding.filter.global")
                                      : t("onboarding.filter.china"),
                                  rows: egressRows,
                                },
                              ];

                        const visible = groups.filter((g) => g.rows.length > 0);

                        if (visible.length === 0) {
                          return (
                            <div className="rounded-panel border border-dashed border-zinc-200/85 bg-white/70 px-4 py-6 text-center text-label-xs text-zinc-500 dark:border-white/[0.08] dark:bg-zinc-900/50 dark:text-zinc-400">
                              {t("onboarding.noMatch")}
                            </div>
                          );
                        }

                        return visible.map((group) => {
                          const picked = group.rows.filter((r) =>
                            selectedEgress.has(r.plugin.id)
                          ).length;
                          return (
                            <div key={group.key}>
                              <div className="mb-1.5 flex items-center justify-between px-0.5">
                                <span className="eyebrow">
                                  {group.label ?? t("onboarding.filter.all")}
                                </span>
                                <span className="text-label-xs tabular-nums text-zinc-400 dark:text-zinc-500">
                                  {t("onboarding.egressCount", {
                                    selected: picked,
                                    total: group.rows.length,
                                  })}
                                </span>
                              </div>
                              <div className="overflow-hidden rounded-panel border border-zinc-200/85 bg-white/90 shadow-2xs dark:border-white/[0.08] dark:bg-zinc-900/75">
                                {group.rows.map((row, idx) => {
                                  const isSelected = selectedEgress.has(row.plugin.id);
                                  return (
                                    <button
                                      key={row.plugin.id}
                                      type="button"
                                      data-step-item=""
                                      aria-pressed={isSelected}
                                      onClick={() => toggleEgress(row.plugin.id)}
                                      className={`flex w-full items-center gap-3 border-l-2 px-3.5 py-2.5 text-left transition-colors duration-150 ${
                                        idx > 0
                                          ? "border-t border-zinc-100 dark:border-white/[0.05]"
                                          : ""
                                      } ${
                                        isSelected
                                          ? "border-l-emerald-600 bg-emerald-500/[0.06] hover:bg-emerald-500/[0.09] dark:border-l-emerald-500 dark:bg-emerald-500/[0.1] dark:hover:bg-emerald-500/[0.14]"
                                          : "border-l-transparent hover:bg-zinc-50/90 dark:hover:bg-white/[0.03]"
                                      }`}
                                    >
                                      <ToolBrandIcon toolId={row.plugin.id} size="sm" />
                                      <span className="max-w-[38%] shrink-0 truncate text-body font-medium text-zinc-900 dark:text-zinc-50">
                                        {row.brand.name}
                                      </span>
                                      <span className="min-w-0 flex-1 truncate text-label-xs text-zinc-500 dark:text-zinc-400">
                                        {row.brand.shortTagline || row.plugin.shortTagline}
                                      </span>
                                      {row.plugin.id === "claude_sub" && (
                                        <span className="shrink-0 rounded bg-amber-500/12 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 dark:bg-amber-500/18 dark:text-amber-300">
                                          {t("onboarding.cap.compliance")}
                                        </span>
                                      )}
                                      <SelectionMark active={isSelected} />
                                    </button>
                                  );
                                })}
                              </div>
                            </div>
                          );
                        });
                      })()
                    ) : (
                      (() => {
                        const rows = ingressRows;
                        if (rows.length === 0) {
                          return (
                            <div className="rounded-panel border border-dashed border-zinc-200/85 bg-white/70 px-4 py-6 text-center text-label-xs text-zinc-500 dark:border-white/[0.08] dark:bg-zinc-900/50 dark:text-zinc-400">
                              {t("onboarding.noMatch")}
                            </div>
                          );
                        }
                        const picked = rows.filter((r) => selectedIngress.has(r.plugin.id)).length;
                        return (
                          <div>
                            <div className="mb-1.5 flex items-center justify-between px-0.5">
                              <span className="eyebrow">{t("onboarding.step.agents")}</span>
                              <span className="text-label-xs tabular-nums text-zinc-400 dark:text-zinc-500">
                                {t("onboarding.ingressCount", {
                                  selected: picked,
                                  total: rows.length,
                                })}
                              </span>
                            </div>
                            <div className="overflow-hidden rounded-panel border border-zinc-200/85 bg-white/90 shadow-2xs dark:border-white/[0.08] dark:bg-zinc-900/75">
                              {rows.map((row, idx) => {
                                const isSelected = selectedIngress.has(row.plugin.id);
                                const isDetected = detectedAgentIds.has(row.plugin.id);
                                return (
                                  <button
                                    key={row.plugin.id}
                                    type="button"
                                    data-step-item=""
                                    aria-pressed={isSelected}
                                    onClick={() => toggleIngress(row.plugin.id)}
                                    className={`flex w-full items-center gap-3 border-l-2 px-3.5 py-2.5 text-left transition-colors duration-150 ${
                                      idx > 0
                                        ? "border-t border-zinc-100 dark:border-white/[0.05]"
                                        : ""
                                    } ${
                                      isSelected
                                        ? "border-l-emerald-600 bg-emerald-500/[0.06] hover:bg-emerald-500/[0.09] dark:border-l-emerald-500 dark:bg-emerald-500/[0.1] dark:hover:bg-emerald-500/[0.14]"
                                        : "border-l-transparent hover:bg-zinc-50/90 dark:hover:bg-white/[0.03]"
                                    }`}
                                  >
                                    <AgentBrandIcon
                                      agentId={row.plugin.id as AgentIconKind}
                                      size="sm"
                                    />
                                    <span className="max-w-[38%] shrink-0 truncate text-body font-medium text-zinc-900 dark:text-zinc-50">
                                      {row.displayName}
                                    </span>
                                    <span className="min-w-0 flex-1 truncate text-label-xs text-zinc-500 dark:text-zinc-400">
                                      <span className="font-mono text-[10.5px] text-zinc-400 dark:text-zinc-500">
                                        {protocolLabel(row.plugin.wireProtocols[0])}
                                      </span>
                                      {(row.brand.shortTagline || row.plugin.shortTagline) && (
                                        <span>
                                          {" · "}
                                          {row.brand.shortTagline || row.plugin.shortTagline}
                                        </span>
                                      )}
                                    </span>
                                    {isDetected && (
                                      <span className="inline-flex shrink-0 items-center gap-1 rounded-full bg-emerald-500/12 px-1.5 py-0.5 text-[10px] font-medium text-emerald-700 dark:bg-emerald-500/18 dark:text-emerald-300">
                                        <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" />
                                        {t("onboarding.detectedBadge")}
                                      </span>
                                    )}
                                    <SelectionMark active={isSelected} />
                                  </button>
                                );
                              })}
                            </div>
                          </div>
                        );
                      })()
                    )}

                    <div className="flex items-center gap-2 rounded-control border border-zinc-200/75 bg-white/75 px-3.5 py-2.5 text-label-xs text-zinc-600 dark:border-white/[0.07] dark:bg-white/[0.025] dark:text-zinc-400">
                      {step === 1 ? (
                        <KeyRound
                          className="h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400"
                          aria-hidden="true"
                        />
                      ) : (
                        <Compass
                          className="h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400"
                          aria-hidden="true"
                        />
                      )}
                      <span>
                        {step === 1
                          ? t("onboarding.apiAssetsNote")
                          : t("onboarding.pluginCenterNote")}
                      </span>
                    </div>
                  </div>
                </div>
              </div>
            )}
          </div>

          {/* Right Living Local Topology Preview Rail —— 三步常驻 */}
          <aside className="hidden w-[300px] shrink-0 flex-col border-l border-zinc-200/75 bg-white lg:flex xl:w-[320px] dark:border-white/[0.07] dark:bg-zinc-950">
            <TopologyRail
              t={t}
              egressPlugins={builtinEgress}
              ingressPlugins={builtinIngress}
              selectedEgress={selectedEgress}
              selectedIngress={selectedIngress}
              detectedAgentIds={detectedAgentIds}
              activeStep={visualStep}
              gatewayAddr={gatewayAddr}
            />
          </aside>
        </main>
      )}

      {/* Narrow Window Selection Summary（lg 以下接管拓扑栏的可见性） */}
      {!loadingPlugins && (
        <div className="relative z-10 shrink-0 border-t border-zinc-200/75 bg-white px-4 py-2 lg:hidden dark:border-white/[0.08] dark:bg-zinc-950">
          <div className="flex items-center justify-between gap-3">
            <div className="flex min-w-0 items-center gap-2">
              <span className="eyebrow shrink-0">{t("onboarding.narrowSummaryTitle")}</span>
              <span className="shrink-0 rounded-md border border-zinc-200/80 px-1.5 py-0.5 font-mono text-[10px] text-zinc-600 dark:border-white/[0.08] dark:text-zinc-300">
                {gatewayAddr}
              </span>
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
                <div className="scrollbar-none mt-1.5 flex gap-1.5 overflow-x-auto">
                  {selectedEgressList.length === 0 ? (
                    <span className="shrink-0 text-label-xs text-zinc-400 dark:text-zinc-500">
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
                <div className="scrollbar-none mt-1.5 flex gap-1.5 overflow-x-auto">
                  {selectedIngressList.length === 0 ? (
                    <span className="shrink-0 text-label-xs text-zinc-400 dark:text-zinc-500">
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
      <footer className="relative z-10 flex min-h-14 shrink-0 items-center justify-between gap-4 border-t border-zinc-200/75 bg-white px-5 dark:border-white/[0.08] dark:bg-zinc-950">
        <div className="flex min-w-0 items-center gap-3">
          <button
            type="button"
            onClick={handleSkip}
            disabled={saving}
            className="btn btn-sm btn-ghost shrink-0 font-normal text-zinc-500 hover:text-zinc-900 dark:text-zinc-400 dark:hover:text-zinc-100"
          >
            {t("onboarding.skip")}
          </button>
          <span
            aria-hidden="true"
            className="hidden h-3.5 w-px bg-zinc-200/80 sm:inline-block dark:bg-white/[0.08]"
          />
          {loadError ? (
            <div className="flex items-center gap-2 text-xs text-rose-600 dark:text-rose-400" role="alert">
              <span>{t("onboarding.loadFailed")}</span>
              <button
                type="button"
                onClick={() => setLoadRetryNonce((n) => n + 1)}
                className="btn btn-xs btn-secondary"
              >
                {t("onboarding.retry")}
              </button>
            </div>
          ) : (
            escHint && (
              <p role="status" aria-live="polite" className="hint-text truncate">
                {t("onboarding.skipHint")}
              </p>
            )
          )}
          <span className="hidden text-label-xs tabular-nums text-zinc-500 sm:inline dark:text-zinc-400">
            {t("onboarding.summaryCount", {
              egress: selectedEgress.size,
              ingress: selectedIngress.size,
            })}
          </span>
        </div>

        <div className="flex shrink-0 items-center gap-2">
          {visualStep > 0 && (
            <button
              type="button"
              onClick={() => gotoStep(Math.max(0, visualStep - 1) as WizardStep)}
              disabled={saving}
              className="group btn btn-sm btn-secondary gap-1 transition-[transform,background-color,border-color,color] duration-150 active:scale-[0.98]"
            >
              <ArrowLeft className="h-3.5 w-3.5 transition-transform duration-150 group-hover:-translate-x-0.5" />
              {t("onboarding.back")}
            </button>
          )}
          {visualStep < 2 ? (
            <button
              type="button"
              onClick={() => gotoStep(Math.min(2, visualStep + 1) as WizardStep)}
              disabled={cannotProceed}
              className="group btn btn-sm btn-primary gap-1.5 px-4 transition-[transform,background-color,border-color,color] duration-150 active:scale-[0.98]"
            >
              {t("onboarding.continue")}
              <ArrowRight className="h-3.5 w-3.5 transition-transform duration-150 group-hover:translate-x-0.5" />
              <span className="font-mono text-[10px] opacity-70" aria-hidden="true">
                {shortcutHint}
              </span>
            </button>
          ) : (
            <button
              type="button"
              onClick={() => void handleFinish()}
              disabled={saving || cannotProceed}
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
