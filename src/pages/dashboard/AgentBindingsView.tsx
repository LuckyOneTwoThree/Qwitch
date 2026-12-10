import { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowDown,
  ArrowDownWideNarrow,
  ArrowRight,
  ArrowUp,
  Check,
  CheckCircle2,
  CheckSquare,
  Copy,
  CopyCheck,
  Crown,
  FileCode2,
  Flame,
  PanelLeftClose,
  PanelLeftOpen,
  PackageOpen,
  Plus,
  Puzzle,
  RefreshCw,
  RotateCcw,
  Search,
  ShieldAlert,
  Sparkles,
  ShieldCheck,
  SlidersHorizontal,
  Square,
  Star,
  Terminal,
  Trash2,
  Unlink,
  Wrench,
  X,
} from "lucide-react";
import type { NavSection } from "./types";
import { invoke } from "@tauri-apps/api/core";
import { useOptionalQwitch } from "../../context/QwitchContext";
import { useCooldownNowMs, usePoolPrototype } from "../../context/usePoolPrototypeStore";
import { isApiProviderToolId } from "../../types/apiProvider";
import {
  WIRE_PROTOCOL_META,
  buildAgentConfigSnippets,
  buildLiveModelLabels,
  computeAgentExposedModels,
  computeExposedModelsByAgent,
  formatScopedModelId,
  splitScopedModelId,
} from "../../data/mockPoolData";
import type { AgentBinding, PoolStrategy, TargetAgentId } from "../../types/pool";
import type { CompatibilityReport } from "../../types/plugin";
import { AgentBrandIcon, UpstreamMemberIcon } from "../../components/AgentBrandIcon";
import { getAgentDisplayName, getToolBrandMeta } from "../../domain/toolRegistry";
import { CompatibilityBadge } from "../../components/plugins/CompatibilityBadge";
import { ConfirmDialog } from "../../components/ui/ConfirmDialog";
import { OverflowMenu } from "../../components/ui/OverflowMenu";
import { Tooltip } from "../../components/ui/Tooltip";
import { useViewScene } from "../../components/ui/gsap";
import { useSlidingIndicator } from "../../components/ui/useSlidingIndicator";
import { useRovingTablist } from "../../components/ui/useRovingTablist";
import { GatewayPortModal } from "../../components/gateway/GatewayPortModal";
import { ConfigDiffModal, type DiffActionKind } from "../../components/pool/ConfigDiffModal";
import {
  gatewayUnsupportedReason,
  isToolGatewayRoutable,
  isToolScopeReadonly,
} from "../../domain/toolScope";
import {
  formatModelSpec,
  formatModelSpecTitle,
  formatTokenCount,
  hasDistinctContextTiers,
  splitModelTierId,
} from "../../domain/modelMeta";
import { getPluginById, usePluginCatalog } from "../../domain/pluginCatalog";
import { buildToolRailIds } from "./agentToolRail";
import { t as translate, useI18n, type MessageKey } from "../../i18n";

type ModelLike = { id: string; isFree?: boolean; creditMultiplier?: number };

/// 与 Rust `recommended_model_options_for_tool` 保持一致的「有内置推荐目录」工具集
const TOOLS_WITH_PRESET = new Set(["codearts", "lobsterai", "doubaowork"]);

function isLowRateModel(opt: ModelLike) {
  return (
    Boolean(opt.isFree) ||
    (typeof opt.creditMultiplier === "number" && opt.creditMultiplier <= 0.25) ||
    /flash|turbo|mini|fast/i.test(opt.id)
  );
}

function isFlagshipModel(opt: ModelLike) {
  const { baseId } = splitModelTierId(opt.id);
  return (
    (typeof opt.creditMultiplier === "number" && opt.creditMultiplier >= 0.45) ||
    /pro|max|k3|seed-2\.1|pangu|claude/i.test(baseId)
  );
}

/** 去掉展示名里的「工具短名 · 」前缀，配合左侧品牌图标，避免模型名过长 */
function shortModelLabel(name: string): string {
  const parts = name.split(" · ");
  return parts.length > 1 ? parts.slice(1).join(" · ") : name;
}

type ModelQuickFilter = "all" | "checked" | "low_rate" | "flagship";
type AgentSubTab = "models" | "scheduling" | "connection";

/** 二级 Tab 的固定顺序，供 roving tabindex 的方向键导航使用。 */
const AGENT_SUB_TAB_IDS = ["models", "scheduling", "connection"] as const;

const AGENT_STRATEGY_OPTIONS: ReadonlyArray<{
  id: PoolStrategy;
  shortLabelKey: MessageKey;
  descKey: MessageKey;
}> = [
  {
    id: "order",
    shortLabelKey: "agents.strategy.order.short",
    descKey: "agents.strategy.order.desc",
  },
  {
    id: "quota_first",
    shortLabelKey: "agents.strategy.quota.short",
    descKey: "agents.strategy.quota.desc",
  },
];

/** 没有任何可用订阅资产时的模型配置空态：不铺一屏「未探测 / 0 个模型」。 */
function NoSubscriptionAssets({
  agentName,
  loading,
  onNavigate,
}: {
  agentName: string;
  loading: boolean;
  onNavigate?: (nav: NavSection) => void;
}) {
  const { t } = useI18n();
  if (loading) {
    return (
      <div
        role="status"
        aria-busy="true"
        aria-label={t("agents.loadingAssetsAria")}
        className="space-y-2 rounded-2xl border border-zinc-200/70 bg-white/60 p-4 dark:border-zinc-800/70 dark:bg-zinc-900/30"
      >
        <div className="skeleton h-4 w-40 rounded" />
        <div className="skeleton h-9 w-full rounded-lg" />
        <div className="skeleton h-9 w-5/6 rounded-lg" />
      </div>
    );
  }
  return (
    <div className="flex flex-col items-center justify-center gap-2 rounded-2xl border border-dashed border-zinc-300/80 bg-white/60 px-6 py-14 text-center dark:border-zinc-700/70 dark:bg-zinc-900/30">
      <PackageOpen className="h-6 w-6 text-zinc-400 dark:text-zinc-500" aria-hidden="true" />
      <h3 className="text-sm font-semibold text-zinc-900 dark:text-zinc-100">
        {t("agents.noAssetsTitle")}
      </h3>
      <p className="max-w-md text-xs leading-relaxed text-zinc-600 dark:text-zinc-400">
        {t("agents.noAssetsDesc", { agentName })}
      </p>
      {onNavigate && (
        <div className="mt-2 flex flex-wrap items-center justify-center gap-2">
          <button
            type="button"
            onClick={() => onNavigate("all")}
            className="btn btn-sm btn-primary gap-1.5"
          >
            <Plus className="h-3.5 w-3.5" aria-hidden="true" />
            {t("agents.goImport")}
          </button>
          <button
            type="button"
            onClick={() => onNavigate("api_assets")}
            className="btn btn-sm btn-secondary gap-1.5"
          >
            {t("dashboard.addApiProvider")}
            <ArrowRight className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>
      )}
    </div>
  );
}

function renderStatusBadge(status: AgentBinding["status"], compact = false) {
  const padClass = compact ? "px-1.5 py-0.5 text-label-xs" : "";
  switch (status) {
    case "bound":
      return (
        <span className={`badge badge-success ${padClass}`}>
          <CheckCircle2 className="h-3 w-3 shrink-0" aria-hidden="true" />
          {translate("agents.status.bound")}
        </span>
      );
    case "drifted":
      return (
        <span className={`badge badge-warn ${padClass}`}>
          <AlertTriangle className="h-3 w-3 shrink-0" aria-hidden="true" />
          {translate("agents.status.drifted")}
        </span>
      );
    case "needs_restart":
      return (
        <span className={`badge badge-info ${padClass}`}>
          <RotateCcw className="h-3 w-3 shrink-0" aria-hidden="true" />
          {translate("agents.status.needsRestart")}
        </span>
      );
    case "unbound":
      return <span className={`badge badge-neutral ${padClass}`}>{translate("agents.status.unbound")}</span>;
  }
}

function agentStatusMeta(status: AgentBinding["status"]): {
  dotClass: string;
  label: string;
} {
  switch (status) {
    case "bound":
      return { dotClass: "dot-success", label: translate("agents.status.bound") };
    case "drifted":
      return { dotClass: "dot-warn", label: translate("agents.status.drifted") };
    case "needs_restart":
      return { dotClass: "dot-info", label: translate("agents.status.needsRestart") };
    case "unbound":
      return { dotClass: "dot-muted", label: translate("agents.status.unbound") };
  }
}

const AGENT_RAIL_COLLAPSED_KEY = "qwitch.agents.railCollapsed";

function readAgentRailCollapsed(): boolean {
  try {
    return localStorage.getItem(AGENT_RAIL_COLLAPSED_KEY) === "true";
  } catch {
    return false;
  }
}

export function AgentBindingsView({
  highlightAgentId,
  onOpenPluginSettings,
  onNavigate,
}: {
  highlightAgentId?: TargetAgentId | null;
  onOpenPluginSettings?: () => void;
  onNavigate?: (nav: NavSection) => void;
}) {
  const { t } = useI18n();
  const qwitchCtx = useOptionalQwitch();
  const apiProviders = useMemo(
    () => qwitchCtx?.apiProviders ?? [],
    [qwitchCtx?.apiProviders]
  );
  const apiProviderMap = useMemo(
    () => new Map(apiProviders.map((p) => [p.id, p])),
    [apiProviders]
  );
  const resolveToolName = useMemo(
    () => (tid: string) =>
      apiProviderMap.get(tid)?.name ?? getToolBrandMeta(tid, qwitchCtx?.adapters).name,
    [apiProviderMap, qwitchCtx?.adapters]
  );

  const nowMs = useCooldownNowMs();
  const {
    gateway,
    pools,
    candidates,
    isWorkspaceReady,
    agentBindings: allAgentBindings,
    isRefreshingModels,
    refreshUpstreamModels,
    cycleBridgeRuntime,
    toggleProxySimulation,
    updateAgentMountedPools,
    unbindAgent,
    clearAgentWiring,
    clearAllAgentWiring,
    repairAgentDrift,
    restartAgentClient,
    restartingAgentId,
    refreshAgentRunning,
    toggleAgentOption,
    injectMemberCooldown,
    clearMemberCooldown,
    authorizeCodeArtsIsolated,
    applyAccountPresetModels,
    getAgentToolModelOptions,
    getAgentToolEnabledModelIds,
    getAgentToolAccounts,
    getAgentPrimaryPool,
    setAgentToolModels,
    selectAllAgentToolModels,
    selectLowRateAgentToolModels,
    invertAgentToolModels,
    clearAgentToolModels,
    setAgentDefaultToolModel,
    promoteAgentToolPrimaryAccount,
    reorderAgentToolAccount,
    toggleAgentToolAccountEnabled,
    setAllAgentToolAccountsEnabled,
    sortAgentToolAccountsByQuota,
    updateAgentToolRoutingOptions,
    syncToolScheduleToAllAgents,
    copyAgentToolModelPlan,
    syncAgentToolModelPlanToAllAgents,
    getAgentConfiguredToolIds,
    copyAgentAllToolModelPlans,
    syncAllToolModelPlansToAllAgents,
  } = usePoolPrototype();

  // 入口插件被移除或停用后，Agent 接入列表不再展示它；历史绑定数据仍保留。
  const pluginCatalog = usePluginCatalog();
  const agentBindings = useMemo(() => {
    void pluginCatalog;
    return allAgentBindings.filter((binding) => {
      const plugin = getPluginById(binding.agentId);
      return !plugin || (plugin.added !== false && plugin.enabled !== false);
    });
  }, [allAgentBindings, pluginCatalog]);

  const isTauriRuntime =
    typeof window !== "undefined" &&
    ("__TAURI_INTERNALS__" in window || "__TAURI__" in window);

  const [selectedAgentId, setSelectedAgentId] = useState<TargetAgentId>(
    highlightAgentId ?? agentBindings[0]?.agentId ?? ""
  );
  const [subTab, setSubTab] = useState<AgentSubTab>("models");
  // 默认不预设工具：由 orderedToolIds 的第一项决定当前工具，避免"没导入 workbuddy
  // 却先跳到 workbuddy"这种与账号不符的初始选中
  const [selectedToolId, setSelectedToolId] = useState<string>("");
  const [modelSearch, setModelSearch] = useState<string>("");
  const [modelQuickFilter, setModelQuickFilter] = useState<ModelQuickFilter>("all");
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [diffModal, setDiffModal] = useState<{
    binding: AgentBinding;
    actionKind: DiffActionKind;
    nextPoolIds?: string[];
    mountedPoolNames: string[];
    defaultModelDisplay?: string | null;
    beforeText: string;
    afterText: string;
  } | null>(null);
  const [clearConfirm, setClearConfirm] = useState<{
    mode: "restore" | "force";
    agentId?: TargetAgentId;
  } | null>(null);
  const [portModalOpen, setPortModalOpen] = useState(false);
  const [compatMap, setCompatMap] = useState<Record<string, CompatibilityReport>>({});
  const [agentRailCollapsed, setAgentRailCollapsed] = useState<boolean>(readAgentRailCollapsed);
  const subTabListRef = useRef<HTMLDivElement | null>(null);
  const subTabIndicator = useSlidingIndicator(subTabListRef, subTab);
  // 模型快筛分段控件的高亮滑块：此前是「选中项换背景色」的硬切，
  // 改为滑动指示器后切换有连续感，且与设置页/视图切换器共用一套视觉。
  const modelFilterTrackRef = useRef<HTMLDivElement | null>(null);
  const modelFilterIndicator = useSlidingIndicator(
    modelFilterTrackRef,
    modelQuickFilter
  );
  // 二级 Tab 的 roving tabindex：键盘用户按一次 Tab 进入后用方向键在
  // 「模型 / 调度 / 连接」之间移动，而不是需要按三次 Tab 逐个穿过。
  const subTabRoving = useRovingTablist(
    AGENT_SUB_TAB_IDS,
    subTab,
    setSubTab as (id: string) => void,
    subTabListRef
  );
  // 右侧内容区的作用域引用：用于在二级 Tab 切换时编排面板淡入。
  // 此前三个子面板是硬切换，内容整块闪一下；加上淡入后切换有了连续感。
  const panelScopeRef = useRef<HTMLDivElement | null>(null);
  useViewScene(panelScopeRef, subTab);
  const isMacPlatform =
    typeof navigator !== "undefined" && /Mac|iPhone|iPad|iPod/i.test(navigator.platform);
  const toggleAgentRail = () => {
    setAgentRailCollapsed((v) => {
      const next = !v;
      if (next) {
        setAgentSearch("");
        setAgentStatusFilter("all");
      }
      try {
        localStorage.setItem(AGENT_RAIL_COLLAPSED_KEY, String(next));
      } catch {
        /* ignore */
      }
      return next;
    });
  };
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || !e.shiftKey || e.altKey) return;
      if (e.key !== "\\" && e.code !== "Backslash") return;
      if (document.querySelector('[role="alertdialog"], [role="dialog"][aria-modal="true"]')) {
        return;
      }
      const target = e.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable)
      ) {
        return;
      }
      e.preventDefault();
      toggleAgentRail();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);
  const [agentSearch, setAgentSearch] = useState("");
  const [agentStatusFilter, setAgentStatusFilter] = useState<
    "all" | "bound" | "drifted" | "unbound"
  >("all");
  // 窄窗下筛选面板的展开态
  const [railFilterOpen, setRailFilterOpen] = useState(false);

  useEffect(() => {
    if (highlightAgentId) {
      setSelectedAgentId(highlightAgentId);
    }
  }, [highlightAgentId]);

  // 每 6s 轻量刷新各目标应用运行状态，使按钮在「启动 / 重启」间自动切换（隐藏至托盘时暂停轮询）
  useEffect(() => {
    refreshAgentRunning();
    const timer = window.setInterval(() => {
      if (document.visibilityState === "visible") {
        refreshAgentRunning();
      }
    }, 6000);
    const handleVisibility = () => {
      if (document.visibilityState === "visible") {
        refreshAgentRunning();
      }
    };
    document.addEventListener("visibilitychange", handleVisibility);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", handleVisibility);
    };
  }, [refreshAgentRunning]);

  const activeBinding = useMemo(
    () =>
      agentBindings.find((b) => b.agentId === selectedAgentId) ??
      agentBindings[0] ??
      null,
    [agentBindings, selectedAgentId]
  );

  // 只列「真有上游账号」或「该 Agent 已经配过模型」的订阅工具。
  //
  // 旧实现从 7 个内置工具的全集出发，于是没导入的订阅也会占一排切换项，点进去还是
  // 一份静态模型目录——选中的模型根本没有账号可路由，纯属噪音。没有账号的工具不出现，
  // 它们的入口是「订阅账号 → 导入账号」。
  const orderedToolIds = useMemo(
    () => {
      void pluginCatalog;
      return buildToolRailIds({
        candidateToolIds: candidates.map((c) => c.toolId),
        enabledApiProviderIds: apiProviders.filter((p) => p.enabled).map((p) => p.id),
        configuredToolIds: activeBinding
          ? getAgentConfiguredToolIds(activeBinding.agentId)
          : [],
      });
    },
    [candidates, apiProviders, activeBinding, getAgentConfiguredToolIds, pluginCatalog]
  );

  const activeToolId = useMemo(
    () => (orderedToolIds.includes(selectedToolId) ? selectedToolId : (orderedToolIds[0] ?? "")),
    [orderedToolIds, selectedToolId]
  );

  const orderedToolIdsKey = useMemo(() => orderedToolIds.join(","), [orderedToolIds]);

  // 工具栏 Tab 的 roving tabindex：工具数量随用户导入的资产动态变化，
  // 方向键在当前可见的工具之间循环移动。
  const toolRailListRef = useRef<HTMLDivElement | null>(null);
  const toolRailRoving = useRovingTablist(
    orderedToolIds,
    activeToolId,
    (id) => {
      setSelectedToolId(id);
      setModelSearch("");
      setModelQuickFilter("all");
    },
    toolRailListRef
  );

  useEffect(() => {
    const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
    if (!isTauri || !activeBinding?.agentId || !orderedToolIdsKey) {
      // 没有可用 Agent/工具时清空旧兼容性结果，避免展示已不存在的工具行。
      setCompatMap({});
      return;
    }
    let cancelled = false;
    invoke<Record<string, CompatibilityReport>>("check_agent_egress_compatibility_cmd", {
      agentId: activeBinding.agentId,
      egressPluginIds: orderedToolIdsKey.split(","),
    })
      .then((res) => {
        if (!cancelled) setCompatMap(res);
      })
      .catch(() => {
        if (!cancelled) setCompatMap({});
      });
    return () => {
      cancelled = true;
    };
  }, [activeBinding?.agentId, orderedToolIdsKey]);

  // 实时探测到的模型展示名优先于静态兜底目录
  const liveModelLabels = useMemo(() => buildLiveModelLabels(candidates), [candidates]);

  const activeExposedModels = useMemo(() => {
    if (!activeBinding) return [];
    return computeAgentExposedModels(activeBinding, pools, nowMs, liveModelLabels);
  }, [activeBinding, pools, nowMs, liveModelLabels]);

  const defaultExposedItem = useMemo(
    () => activeExposedModels.find((m) => m.isDefault) ?? activeExposedModels[0] ?? null,
    [activeExposedModels]
  );

  const activeAgentPool = useMemo(
    () => (activeBinding ? getAgentPrimaryPool(activeBinding.agentId) : null),
    [activeBinding, getAgentPrimaryPool]
  );

  const toolModelOptions = useMemo(
    () => getAgentToolModelOptions(activeToolId),
    [activeToolId, getAgentToolModelOptions]
  );

  const enabledBareModelIds = useMemo(
    () =>
      activeBinding
        ? getAgentToolEnabledModelIds(activeBinding.agentId, activeToolId)
        : [],
    [activeBinding, activeToolId, getAgentToolEnabledModelIds]
  );

  const enabledModelSet = useMemo(
    () => new Set(enabledBareModelIds),
    [enabledBareModelIds]
  );

  // 可作为「方案来源」的其他 Agent：同一工具下已经勾过模型，才有复制价值
  const modelPlanCopySources = useMemo(() => {
    if (!activeBinding) return [];
    return agentBindings
      .filter((b) => b.agentId !== activeBinding.agentId)
      .map((b) => ({
        agentId: b.agentId,
        name: b.name,
        modelCount: getAgentToolEnabledModelIds(b.agentId, activeToolId).length,
        toolCount: getAgentConfiguredToolIds(b.agentId).length,
      }))
      .filter((s) => s.modelCount > 0)
      .sort((a, b) => b.modelCount - a.modelCount);
  }, [
    activeBinding,
    activeToolId,
    agentBindings,
    getAgentConfiguredToolIds,
    getAgentToolEnabledModelIds,
  ]);

  // 当前 Agent 已经配过模型的订阅工具（决定「全部订阅」批量同步的范围）
  const configuredToolIds = useMemo(
    () => (activeBinding ? getAgentConfiguredToolIds(activeBinding.agentId) : []),
    [activeBinding, getAgentConfiguredToolIds]
  );

  // 全局范围（跨订阅）的「方案来源」：不依赖当前选中的是哪个订阅
  const modelPlanGlobalSources = useMemo(() => {
    if (!activeBinding) return [];
    return agentBindings
      .filter((b) => b.agentId !== activeBinding.agentId)
      .map((b) => ({
        agentId: b.agentId,
        name: b.name,
        toolCount: getAgentConfiguredToolIds(b.agentId).length,
      }))
      .filter((s) => s.toolCount > 0)
      .sort((a, b) => b.toolCount - a.toolCount);
  }, [activeBinding, agentBindings, getAgentConfiguredToolIds]);

  const filteredToolModels = useMemo(() => {
    const q = modelSearch.trim().toLowerCase();
    return toolModelOptions.filter((opt) => {
      if (modelQuickFilter === "checked" && !enabledModelSet.has(opt.id)) {
        return false;
      }
      if (modelQuickFilter === "low_rate" && !isLowRateModel(opt)) {
        return false;
      }
      if (modelQuickFilter === "flagship" && !isFlagshipModel(opt)) {
        return false;
      }
      if (!q) return true;
      return `${opt.displayName} ${opt.id} ${opt.vendorWireId} ${opt.family}`
        .toLowerCase()
        .includes(q);
    });
  }, [toolModelOptions, modelQuickFilter, enabledModelSet, modelSearch]);

  const filterCounts = useMemo(() => {
    let lowRate = 0;
    let flagship = 0;
    for (const opt of toolModelOptions) {
      if (isLowRateModel(opt)) {
        lowRate += 1;
      }
      if (isFlagshipModel(opt)) {
        flagship += 1;
      }
    }
    return {
      all: toolModelOptions.length,
      checked: enabledBareModelIds.length,
      lowRate,
      flagship,
    };
  }, [toolModelOptions, enabledBareModelIds.length]);

  const toolAccounts = useMemo(
    () =>
      activeBinding
        ? getAgentToolAccounts(activeBinding.agentId, activeToolId)
        : [],
    [activeBinding, activeToolId, getAgentToolAccounts]
  );

  const [customModelWire, setCustomModelWire] = useState<string>("");
  const [customEndpointPreset, setCustomEndpointPreset] = useState<"env" | "cline" | "cursor">(
    "env"
  );

  const customExportModels = useMemo(() => {
    if (activeExposedModels.length > 0) {
      return activeExposedModels.map((m) => ({
        wireId: m.wireModelId,
        label: m.displayName,
      }));
    }
    return toolModelOptions.slice(0, 6).map((m) => ({
      wireId: formatScopedModelId(activeToolId, m.id),
      label: `${resolveToolName(activeToolId)} · ${m.displayName}`,
    }));
  }, [activeExposedModels, toolModelOptions, activeToolId, resolveToolName]);

  const effectiveCustomWire = useMemo(() => {
    if (customExportModels.some((m) => m.wireId === customModelWire)) {
      return customModelWire;
    }
    return (
      defaultExposedItem?.wireModelId ??
      customExportModels[0]?.wireId ??
      "workbuddy/deepseek-v4-pro"
    );
  }, [customExportModels, customModelWire, defaultExposedItem]);

  const copyTimerRef = useRef<number | null>(null);
  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  const copyText = (id: string, text: string) => {
    const markCopied = () => {
      setCopiedId(id);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => {
        copyTimerRef.current = null;
        setCopiedId((prev) => (prev === id ? null : prev));
      }, 1500);
    };
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      // 只有真正写入成功才显示「已复制」
      void navigator.clipboard.writeText(text).then(markCopied).catch(() => {});
    }
  };

  const openDiffForMountChange = (binding: AgentBinding, nextPoolIds: string[]) => {
    const useRealUnbindSnippets =
      nextPoolIds.length === 0 &&
      Boolean(binding.beforeSnippet?.trim()) &&
      Boolean(binding.afterSnippet?.trim());
    const snippets = useRealUnbindSnippets
      ? {
          beforeSnippet: binding.beforeSnippet,
          afterSnippet: binding.afterSnippet,
        }
      : buildAgentConfigSnippets(
          binding.agentId,
          nextPoolIds,
          binding.defaultModelKey,
          pools,
          gateway,
          binding.options,
          false
        );
    const exposed = computeAgentExposedModels(
      {
        agentId: binding.agentId,
        mountedPoolIds: nextPoolIds,
        defaultModelKey: binding.defaultModelKey,
      },
      pools,
      nowMs,
      liveModelLabels
    );
    const defaultItem = exposed.find((e) => e.isDefault) ?? exposed[0] ?? null;
    setDiffModal({
      binding,
      actionKind: nextPoolIds.length === 0 ? "unbind" : "update_mounts",
      nextPoolIds,
      mountedPoolNames: nextPoolIds
        .map((id) => pools.find((p) => p.id === id)?.name)
        .filter((n): n is string => Boolean(n)),
      defaultModelDisplay: defaultItem?.displayName ?? null,
      beforeText: snippets.beforeSnippet,
      afterText: snippets.afterSnippet,
    });
  };

  const noProxyCmd = "export NO_PROXY=127.0.0.1,localhost,::1";
  const resolvedGatewayToken =
    activeBinding?.gatewayToken ??
    `qwitch-bind-${(activeBinding?.agentId ?? "custom").replace(/_/g, "-")}`;
  const customEndpointEnv = `export OPENAI_BASE_URL=http://${gateway.host}:${gateway.port}/v1
export OPENAI_API_KEY=${resolvedGatewayToken}
${t("agents.ui.customEnvDirect", { model: effectiveCustomWire })}
${t("agents.ui.customEnvAnthropic")}
export ANTHROPIC_BASE_URL=http://${gateway.host}:${gateway.port}
export ANTHROPIC_AUTH_TOKEN=${resolvedGatewayToken}`;

  const customEndpointCline = JSON.stringify(
    {
      apiProvider: "openai",
      openAiBaseUrl: `http://${gateway.host}:${gateway.port}/v1`,
      openAiApiKey: resolvedGatewayToken,
      openAiModelId: effectiveCustomWire,
    },
    null,
    2
  );

  const customEndpointCursor = `Override OpenAI Base URL: http://${gateway.host}:${gateway.port}/v1
OpenAI API Key: ${resolvedGatewayToken}
Custom Model ID: ${effectiveCustomWire}`;

  const customEndpointContent =
    customEndpointPreset === "cline"
      ? customEndpointCline
      : customEndpointPreset === "cursor"
        ? customEndpointCursor
        : customEndpointEnv;

  const activeToolName = resolveToolName(activeToolId);
  // 该工具的账号是否全部为「本机只读凭据」：这类账号不参与网关，勾选模型不会生效
  const toolAccountsForScope = candidates.filter((c) => c.toolId === activeToolId);
  const scopeReadonly = isToolScopeReadonly(candidates, activeToolId);
  // 网关侧根本没有该工具的上游实现（码道是 AK/SK 签名，无 bearer 令牌）
  const gatewayUnsupported = !isToolGatewayRoutable(activeToolId);
  // 只有「网关根本没有该工具的上游」才会让勾选失去落点；
  // 只读凭据现在也能调度（码道走签名上游），不再阻止勾选
  const scopeNotSelectable = gatewayUnsupported;
  const presetAvailable = TOOLS_WITH_PRESET.has(activeToolId);

  // 模型目录的可信度必须如实展示：实时 / 本机客户端 / 内置预设 / 手工 / 未探测
  const modelSourceBadge = (() => {
    const sources = new Set(toolModelOptions.map((o) => o.source));
    if (toolModelOptions.length === 0) {
      return { label: t("agents.source.unprobed"), tone: "warn" as const };
    }
    if (sources.has("live")) {
      return {
        label:
          sources.size === 1
            ? t("agents.source.live")
            : t("agents.source.partialLive"),
        tone: "ok" as const,
      };
    }
    if (sources.has("client")) {
      return {
        label:
          sources.size === 1
            ? t("agents.source.client")
            : t("agents.source.partialClient"),
        tone: "ok" as const,
      };
    }
    if (sources.has("preset")) {
      return { label: t("agents.source.preset"), tone: "info" as const };
    }
    if (sources.has("cache")) {
      return { label: t("agents.source.cache"), tone: "info" as const };
    }
    return { label: t("agents.source.staticFallback"), tone: "warn" as const };
  })();
  const allModelsUnprobed =
    toolModelOptions.length > 0 &&
    toolModelOptions.every(
      (o) =>
        o.source !== "live" &&
        o.source !== "client" &&
        o.source !== "manual" &&
        o.source !== "preset"
    );
  const currentStrategy: PoolStrategy =
    activeAgentPool?.strategy === "drain"
      ? "order"
      : (activeAgentPool?.strategy ?? "order");
  const currentSkipActive = activeAgentPool?.skipActiveClientAccount ?? true;
  const currentCooldownSec = activeAgentPool?.cooldownSeconds ?? 60;

  const exposedByAgent = useMemo(
    () => computeExposedModelsByAgent(agentBindings, pools, nowMs, liveModelLabels),
    [agentBindings, pools, nowMs, liveModelLabels]
  );

  // 账号库（账号 store）与号池工作区是两次独立装载：任一没到位都算「还在读」，
  // 否则会先按空集合渲染一版「没有资产 / 未绑定」，再跳成真实内容
  const libraryLoading = Boolean(qwitchCtx?.isInitializing) || !isWorkspaceReady;

  const activeStrategyDescKey =
    AGENT_STRATEGY_OPTIONS.find((opt) => opt.id === currentStrategy)?.descKey ??
    AGENT_STRATEGY_OPTIONS[0].descKey;

  const renderToolSwitcher = () => {
    if (!activeBinding) return null;
    // 还在读账号库时不铺任何切换项，也不先说「没有资产」——两种都会闪一下
    if (libraryLoading) {
      return (
        <section
          role="status"
          aria-busy="true"
          aria-label={t("agents.ui.loadingSubscriptionsAria")}
          className="shrink-0 border-b border-zinc-200/80 bg-zinc-50/55 px-3.5 py-2 dark:border-zinc-800/80 dark:bg-zinc-950/35"
        >
          <div className="flex items-center gap-1.5">
            {[0, 1, 2].map((idx) => (
              <div key={idx} className="skeleton h-6 rounded-lg" style={{ width: 78 + idx * 14 }} />
            ))}
          </div>
        </section>
      );
    }
    if (orderedToolIds.length === 0) {
      return (
        <section className="shrink-0 border-b border-zinc-200/80 bg-zinc-50/55 px-3.5 py-2 dark:border-zinc-800/80 dark:bg-zinc-950/35">
          <p className="text-xs text-zinc-500 dark:text-zinc-400">
            {t("agents.ui.noSubscriptionAssets")}
          </p>
        </section>
      );
    }
    return (
      <section className="shrink-0 border-b border-zinc-200/70 bg-zinc-50/45 px-3.5 py-1.5 dark:border-zinc-800/80 dark:bg-zinc-950/30">
        <div
          ref={toolRailListRef}
          role="tablist"
          aria-label={t("agents.toolRailAria")}
          onKeyDown={toolRailRoving.onKeyDown}
          className="flex flex-wrap items-center gap-1"
        >
          {orderedToolIds.map((toolId) => {
            const isActive = toolId === activeToolId;
            const toolName = resolveToolName(toolId);
            const totalToolModels = getAgentToolModelOptions(toolId).length;
            const selectedToolCount = getAgentToolEnabledModelIds(
              activeBinding.agentId,
              toolId
            ).length;
            const toolAccs = getAgentToolAccounts(activeBinding.agentId, toolId);
            const hasDefaultHere =
              defaultExposedItem &&
              splitScopedModelId(defaultExposedItem.modelId).toolId === toolId;
            const compat = compatMap[toolId];
            const compatNote =
              compat?.level === "compatible"
                ? t("agents.ui.compatCompatible")
                : compat?.level === "degraded"
                  ? t("agents.ui.compatDegraded")
                  : compat?.level === "incompatible"
                    ? t("agents.ui.compatIncompatible")
                    : null;
            const tip = [
              toolName,
              toolAccs.length > 0
                ? t("agents.ui.toolTipAccounts", { count: toolAccs.length })
                : t("agents.ui.toolTipNoAccounts"),
              t("agents.ui.toolTipSelected", {
                selected: selectedToolCount,
                total: totalToolModels,
              }),
              compatNote,
            ]
              .filter(Boolean)
              .join(" · ");

            return (
              <button
                key={toolId}
                type="button"
                role="tab"
                data-tab-key={toolId}
                aria-selected={isActive}
                tabIndex={toolRailRoving.tabIndexFor(toolId)}
                title={tip}
                onClick={() => {
                  setSelectedToolId(toolId);
                  setModelSearch("");
                  setModelQuickFilter("all");
                }}
                className={`relative flex items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1.5 text-xs transition-colors ${
                  isActive
                    ? "bg-brand-500/10 font-semibold text-brand-800 after:absolute after:inset-x-2 after:bottom-0 after:h-[2px] after:rounded-full after:bg-brand-500 dark:bg-brand-400/12 dark:text-brand-200 dark:after:bg-brand-400"
                    : selectedToolCount > 0
                      ? "bg-zinc-900/[0.03] font-medium text-zinc-800 hover:bg-zinc-900/[0.06] dark:bg-white/[0.04] dark:text-zinc-200 dark:hover:bg-white/[0.08]"
                      : "text-zinc-500 hover:bg-zinc-900/[0.04] hover:text-zinc-800 dark:text-zinc-400 dark:hover:bg-white/[0.05] dark:hover:text-zinc-200"
                }`}
              >
                <UpstreamMemberIcon toolId={toolId} size="xs" />
                <span>{toolName}</span>
                {compat?.level === "compatible" ? (
                  <span
                    aria-hidden="true"
                    className="h-1.5 w-1.5 shrink-0 rounded-full dot-success"
                  />
                ) : compat ? (
                  <CompatibilityBadge report={compat} />
                ) : null}
                {hasDefaultHere && (
                  <Star
                    className="h-3 w-3 shrink-0 fill-amber-500 text-amber-500"
                    aria-label={t("agents.hasDefaultModelAria")}
                  />
                )}
                <span
                  className={`text-label-xs font-normal tabular-nums ${
                    selectedToolCount > 0
                      ? "font-semibold text-brand-700 dark:text-brand-300"
                      : "text-zinc-400"
                  }`}
                >
                  {selectedToolCount}/{totalToolModels}
                </span>
              </button>
            );
          })}
        </div>
      </section>
    );
  };

  /**
   * Agent 侧栏的搜索 + 状态筛选。
   *
   * 宽窗（≥@3xl）在侧栏展开态常驻显示；窄窗则折叠为一个「筛选」按钮，
   * 点击后展开同一套控件。此前窄窗把整块筛选区 `hidden` 掉了，
   * 导致窄窗口下既不能搜索也不能筛选，用户会以为搜索失效。
   */
  const renderAgentRailFilters = (isHidden = false) => (
    <>
      <div className="relative">
        <Search
          className="pointer-events-none absolute left-2 top-1/2 h-3 w-3 -translate-y-1/2 text-zinc-400"
          aria-hidden="true"
        />
        <input
          type="text"
          value={agentSearch}
          tabIndex={isHidden ? -1 : undefined}
          onChange={(e) => setAgentSearch(e.target.value)}
          aria-label={t("agents.ui.filterAgentClient")}
          placeholder={t("agents.ui.searchAgentPlaceholder")}
          className="field-input w-full py-1 pr-6 pl-6 text-xs"
        />
        {agentSearch && (
          <button
            type="button"
            tabIndex={isHidden ? -1 : undefined}
            aria-label={t("agents.ui.clearAgentSearch")}
            onClick={() => setAgentSearch("")}
            className="absolute top-1/2 right-1.5 -translate-y-1/2 rounded p-1 text-zinc-400 transition hover:bg-zinc-200/70 hover:text-zinc-700 dark:hover:bg-zinc-700 dark:hover:text-zinc-200"
          >
            <X className="h-3 w-3" aria-hidden="true" />
          </button>
        )}
      </div>

      <div className="flex flex-wrap items-center gap-1">
        {(
          [
            { id: "all", label: t("agents.railFilterAll") },
            { id: "bound", label: t("agents.railFilterBound") },
            { id: "drifted", label: t("agents.railFilterDrifted") },
            { id: "unbound", label: t("agents.railFilterUnbound") },
          ] as const
        ).map((item) => {
          const driftedCount =
            item.id === "drifted"
              ? agentBindings.filter((b) => b.status === "drifted").length
              : 0;
          return (
            <button
              key={item.id}
              type="button"
              tabIndex={isHidden ? -1 : undefined}
              aria-pressed={agentStatusFilter === item.id}
              onClick={() => setAgentStatusFilter(item.id)}
              className={`chip chip-outline ${agentStatusFilter === item.id ? "chip-active" : ""}`}
            >
              {item.label}
              {driftedCount > 0 ? ` (${driftedCount})` : ""}
            </button>
          );
        })}
      </div>
    </>
  );

  return (
    <div
      data-view-root
      className="flex flex-col overflow-hidden bg-white dark:bg-[var(--surface-card)] @3xl:h-full @3xl:min-h-0"
    >
      {/* 顶部固定网关状态栏（整页工作台顶栏，不随左右面板滚动） */}
      <section className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-zinc-200/75 bg-zinc-50/75 px-3.5 py-1.5 dark:border-zinc-800 dark:bg-zinc-950/60">
        <div className="flex min-w-0 flex-wrap items-center gap-1.5 text-label-xs">
          <div className="flex items-center gap-1.5">
            <span
              aria-hidden="true"
              className={`h-2 w-2 rounded-full ${
                gateway.running
                  ? "bg-emerald-500 shadow-[0_0_0_3px_rgba(16,185,129,0.16)]"
                  : "bg-zinc-400"
              }`}
            />
            <span className="font-semibold text-zinc-900 dark:text-zinc-100">
              {t("agents.localGateway")}
            </span>
            <button
              type="button"
              onClick={() => setPortModalOpen(true)}
              title={t("agents.gatewayPortTitle")}
              className="rounded bg-zinc-100 px-1.5 py-0.5 font-mono text-label-xs tabular-nums text-zinc-700 transition hover:bg-zinc-200 dark:bg-zinc-800 dark:text-zinc-300 dark:hover:bg-zinc-700"
            >
              {gateway.host}:{gateway.port}
            </button>
          </div>

          {isTauriRuntime ? (
            <>
              <span className="h-3 w-px bg-zinc-200 dark:bg-white/[0.1]" aria-hidden="true" />
              <span
                className={`text-xs ${
                  gateway.bridgeRuntime === "missing"
                    ? "font-medium text-rose-600 dark:text-rose-400"
                    : "text-zinc-500 dark:text-zinc-400"
                }`}
              >
                {t("agents.pluginBridge", { version: gateway.bridgeVersion })}
              </span>
              <span className="h-3 w-px bg-zinc-200 dark:bg-white/[0.1]" aria-hidden="true" />
              <span
                className={`inline-flex items-center gap-1 text-xs font-medium ${
                  gateway.globalProxyDetected
                    ? "text-amber-700 dark:text-amber-300"
                    : "text-emerald-700 dark:text-emerald-300"
                }`}
              >
                {gateway.globalProxyDetected ? (
                  <>
                    <AlertTriangle className="h-3 w-3 shrink-0" aria-hidden="true" />
                    {t("agents.ui.proxyGlobal")}
                  </>
                ) : (
                  <>
                    <Check className="h-3 w-3 shrink-0" aria-hidden="true" />
                    {t("agents.ui.loopbackOk")}
                  </>
                )}
              </span>
            </>
          ) : (
            <>
              <span className="h-3 w-px bg-zinc-200 dark:bg-white/[0.1]" aria-hidden="true" />
              <button
                type="button"
                onClick={cycleBridgeRuntime}
                title={t("agents.ui.toggleOpenCodeProbe")}
                className={`cursor-pointer text-xs transition-colors hover:underline ${
                  gateway.bridgeRuntime === "missing"
                    ? "font-medium text-rose-600 dark:text-rose-400"
                    : "text-zinc-500 hover:text-zinc-800 dark:text-zinc-400 dark:hover:text-zinc-200"
                }`}
              >
                {t("agents.ui.pluginBridge")}{gateway.bridgeVersion}
              </button>
              <span className="h-3 w-px bg-zinc-200 dark:bg-white/[0.1]" aria-hidden="true" />
              <button
                type="button"
                onClick={toggleProxySimulation}
                title={t("agents.ui.toggleProxyProbe")}
                className={`inline-flex cursor-pointer items-center gap-1 text-xs font-medium transition-colors hover:underline ${
                  gateway.globalProxyDetected
                    ? "text-amber-700 dark:text-amber-300"
                    : "text-emerald-700 dark:text-emerald-300"
                }`}
              >
                {gateway.globalProxyDetected ? (
                  <>
                    <AlertTriangle className="h-3 w-3 shrink-0" aria-hidden="true" />
                    {t("agents.ui.proxyGlobal")}
                  </>
                ) : (
                  <>
                    <Check className="h-3 w-3 shrink-0" aria-hidden="true" />
                    {t("agents.ui.loopbackOk")}
                  </>
                )}
              </button>
            </>
          )}
        </div>

        <div className="flex min-w-0 flex-1 items-center justify-end gap-2">
          <OverflowMenu
            display="text"
            label={t("agents.ui.moreActions")}
            items={[
              {
                label: t("agents.ui.clearAllConfig"),
                icon: Trash2,
                danger: true,
                onSelect: () => setClearConfirm({ mode: "restore" }),
              },
            ]}
          />
        </div>
      </section>

      {/* 左右主从分栏主体：宽窗左右独立滚动，窄窗自动降级为顶部单行横向胶囊条 */}
      <div
        className={`flex min-h-0 flex-1 flex-col @3xl:grid @3xl:transition-[grid-template-columns] @3xl:duration-[240ms] @3xl:ease-[var(--ease-out-fast)] ${
          agentRailCollapsed
            ? "@3xl:grid-cols-[68px_minmax(0,1fr)]"
            : "@3xl:grid-cols-[232px_minmax(0,1fr)] @5xl:grid-cols-[248px_minmax(0,1fr)]"
        }`}
      >
        <aside
          aria-label={t("agents.railAria")}
          className="relative flex flex-col border-b border-zinc-200/80 bg-zinc-50/50 p-2 dark:border-zinc-800 dark:bg-zinc-950/40 @3xl:min-h-0 @3xl:border-b-0 @3xl:border-r"
        >
          {/* 桌面端右侧分割线双击快速收起/展开 */}
          <div
            aria-hidden="true"
            onDoubleClick={toggleAgentRail}
            title={
              agentRailCollapsed
                ? t("agents.ui.expandAgentList")
                : t("agents.ui.collapseAgentList")
            }
            className="group/seam absolute inset-y-0 -right-1 z-10 hidden w-2 cursor-col-resize @3xl:flex @3xl:justify-center"
          >
            <span className="h-full w-px bg-transparent transition-colors duration-150 group-hover/seam:bg-brand-500/50 dark:group-hover/seam:bg-brand-400/50" />
          </div>

          {/* 桌面端左侧栏标题与折叠开关 */}
          <div
            className={`hidden items-center border-b border-zinc-200/70 pb-2 dark:border-zinc-800/80 @3xl:flex ${
              agentRailCollapsed ? "justify-center" : "justify-between gap-1.5"
            }`}
          >
            <div
              aria-hidden={agentRailCollapsed}
              className={`flex min-w-0 items-center gap-1.5 overflow-hidden transition-[opacity,max-width,transform] duration-200 ease-[var(--ease-out-fast)] ${
                agentRailCollapsed
                  ? "pointer-events-none max-w-0 -translate-x-2 opacity-0"
                  : "max-w-[160px] translate-x-0 opacity-100"
              }`}
            >
              <span className="truncate text-xs font-semibold text-zinc-800 dark:text-zinc-200">
                {t("agents.ui.ingressAgent")}
              </span>
              <span className="badge badge-neutral shrink-0 tabular-nums">
                {agentBindings.length}
              </span>
            </div>
            <Tooltip
              side="right"
              content={
                agentRailCollapsed
                  ? t("agents.ui.expandAgentList")
                  : t("agents.ui.collapseAgentList")
              }
              shortcut={isMacPlatform ? "⌘⇧\\" : "Ctrl+Shift+\\"}
            >
              <button
                type="button"
                onClick={toggleAgentRail}
                aria-label={
                  agentRailCollapsed
                    ? t("agents.ui.expandAgentList")
                    : t("agents.ui.collapseAgentList")
                }
                className={`btn btn-icon btn-ghost shrink-0 rounded-lg ${
                  agentRailCollapsed ? "h-9 w-9" : "h-7 w-7"
                }`}
              >
                {agentRailCollapsed ? (
                  <PanelLeftOpen className="h-[18px] w-[18px]" aria-hidden="true" />
                ) : (
                  <PanelLeftClose className="h-4 w-4" aria-hidden="true" />
                )}
              </button>
            </Tooltip>
          </div>

          {/* 桌面端展开态：搜索与状态筛选（网格行折叠动画，避免瞬移） */}
          <div
            aria-hidden={agentRailCollapsed}
            className={`hidden transition-[grid-template-rows,opacity,margin] duration-200 ease-[var(--ease-out-fast)] @3xl:grid ${
              agentRailCollapsed
                ? "invisible pointer-events-none mt-0 grid-rows-[0fr] opacity-0"
                : "mt-2 grid-rows-[1fr] opacity-100"
            }`}
          >
            <div className="min-h-0 space-y-1.5 overflow-hidden">
              {renderAgentRailFilters(agentRailCollapsed)}
            </div>
          </div>

          {/* 窄窗（<@3xl）：搜索与筛选折叠为一个「筛选」按钮，点击展开同一套控件。
              没有这个入口时窄窗口下无法搜索 Agent，也无法按状态筛选。 */}
          <div className="@3xl:hidden">
            <button
              type="button"
              onClick={() => setRailFilterOpen((v) => !v)}
              aria-expanded={railFilterOpen}
              aria-controls="agents-rail-filter-panel"
              className="btn btn-xs btn-secondary w-full gap-1.5"
            >
              <SlidersHorizontal className="h-3 w-3" aria-hidden="true" />
              {t("agents.ui.filterAgentClient")}
              {(agentSearch || agentStatusFilter !== "all") && (
                <span
                  aria-hidden="true"
                  className="h-1.5 w-1.5 rounded-full bg-brand-500"
                />
              )}
            </button>
            {railFilterOpen && (
              <div
                id="agents-rail-filter-panel"
                className="mt-1.5 space-y-1.5 animate-fade-up"
              >
                {renderAgentRailFilters()}
              </div>
            )}
          </div>

          {/* 列表主体：窄窗单行横向滚动 + 固定插件入口；宽窗纵向列表 */}
          <div className="flex items-center gap-2 @3xl:mt-2 @3xl:min-h-0 @3xl:flex-1 @3xl:flex-col @3xl:items-stretch">
            <div
              className={`flex min-w-0 flex-1 items-center gap-1.5 overflow-x-auto pb-0.5 @3xl:flex-col @3xl:items-stretch @3xl:overflow-x-visible @3xl:overflow-y-auto @3xl:pb-0 ${
                agentRailCollapsed ? "@3xl:gap-2" : ""
              }`}
            >
              {agentBindings.length === 0 && (
                <div className="px-2 py-2 text-xs text-zinc-500 dark:text-zinc-400">
                  {t("agents.railEmpty")}
                </div>
              )}
              {(() => {
                const visibleBindings = agentBindings.filter((b) => {
                      if (agentStatusFilter !== "all" && b.status !== agentStatusFilter) {
                        return false;
                      }
                      const q = agentSearch.trim().toLowerCase();
                      if (!q) return true;
                      const protoLabel = (WIRE_PROTOCOL_META[b.protocol]?.label ?? b.protocol).toLowerCase();
                      return (
                        b.name.toLowerCase().includes(q) ||
                        b.agentId.toLowerCase().includes(q) ||
                        protoLabel.includes(q)
                      );
                    });

                if (agentBindings.length > 0 && visibleBindings.length === 0) {
                  return (
                    <div className="px-2 py-4 text-center text-xs text-zinc-400">
                      <p>{t("agents.ui.noMatchingAgent")}</p>
                      <button
                        type="button"
                        onClick={() => {
                          setAgentSearch("");
                          setAgentStatusFilter("all");
                        }}
                        className="btn btn-xs btn-secondary mt-2"
                      >
                        {t("agents.ui.clearAgentFilters")}
                      </button>
                    </div>
                  );
                }

                return visibleBindings.map((binding) => {
                  const isSelected = activeBinding?.agentId === binding.agentId;
                  const exposed = exposedByAgent.get(binding.agentId) ?? [];
                  const defModel = exposed.find((m) => m.isDefault) ?? exposed[0];
                  const statusMeta = agentStatusMeta(binding.status);
                  const tipParts = [
                    getAgentDisplayName(binding.agentId, binding.name),
                    WIRE_PROTOCOL_META[binding.protocol]?.label ?? binding.protocol,
                    statusMeta.label,
                    defModel
                      ? t("agents.ui.defaultModelShort", {
                          model: shortModelLabel(defModel.displayName),
                        })
                      : t("agents.ui.noModelConfigured"),
                    t("agents.ui.modelCount", { count: exposed.length }),
                  ];

                  return (
                    <section
                      key={binding.agentId}
                      aria-label={t("agents.cardAria", {
                        name: getAgentDisplayName(binding.agentId, binding.name),
                      })}
                      className={`relative flex shrink-0 flex-row items-center gap-1.5 rounded-lg border transition-[background-color,border-color,color] duration-200 ease-[var(--ease-out-fast)] ${
                        agentRailCollapsed
                          ? "px-2 py-1.5 @3xl:mx-auto @3xl:h-10 @3xl:w-10 @3xl:flex-col @3xl:items-center @3xl:justify-center @3xl:rounded-xl @3xl:p-0"
                          : "px-2 py-1.5 @3xl:flex-col @3xl:items-stretch @3xl:gap-1.5 @3xl:px-2.5 @3xl:py-2"
                      } ${
                        agentRailCollapsed && isSelected
                          ? "@3xl:before:absolute @3xl:before:top-1/2 @3xl:before:-left-1.5 @3xl:before:h-4 @3xl:before:w-[3px] @3xl:before:-translate-y-1/2 @3xl:before:rounded-full @3xl:before:bg-brand-500 dark:@3xl:before:bg-brand-400"
                          : ""
                      } ${
                        isSelected
                          ? "border-brand-500/60 tone-brand font-semibold dark:border-brand-400/50"
                          : binding.status === "drifted"
                            ? "border-amber-500/50 bg-amber-500/[0.06] text-zinc-900 hover:border-amber-500 dark:text-zinc-100"
                            : agentRailCollapsed
                              ? "border-zinc-200/90 bg-zinc-50/70 text-zinc-700 hover:border-zinc-300 hover:bg-zinc-100/80 dark:border-zinc-800 dark:bg-zinc-900/50 dark:text-zinc-300 dark:hover:border-zinc-700 dark:hover:bg-white/[0.06] @3xl:border-transparent @3xl:bg-transparent @3xl:hover:border-zinc-200/70 @3xl:hover:bg-zinc-100/80 dark:@3xl:border-transparent dark:@3xl:bg-transparent dark:@3xl:hover:border-white/[0.08] dark:@3xl:hover:bg-white/[0.06]"
                              : "border-zinc-200/90 bg-zinc-50/70 text-zinc-700 hover:border-zinc-300 hover:bg-zinc-100/80 dark:border-zinc-800 dark:bg-zinc-900/50 dark:text-zinc-300 dark:hover:border-zinc-700 dark:hover:bg-white/[0.06]"
                      }`}
                    >
                      <Tooltip
                        disabled={!agentRailCollapsed}
                        side="right"
                        content={getAgentDisplayName(binding.agentId, binding.name)}
                        subtitle={`${WIRE_PROTOCOL_META[binding.protocol]?.label ?? binding.protocol} · ${
                          defModel
                            ? shortModelLabel(defModel.displayName)
                            : statusMeta.label
                        } · ${t("agents.ui.modelCount", { count: exposed.length })}`}
                        statusDotClass={statusMeta.dotClass}
                      >
                        <button
                          type="button"
                          onClick={() => setSelectedAgentId(binding.agentId)}
                          aria-pressed={isSelected}
                          title={agentRailCollapsed ? undefined : tipParts.join(" · ")}
                          className={`flex min-w-0 flex-1 items-center gap-2 text-left ${
                            agentRailCollapsed ? "@3xl:h-full @3xl:w-full @3xl:justify-center" : ""
                          }`}
                        >
                        <span className="relative inline-flex shrink-0">
                          <AgentBrandIcon
                            agentId={binding.agentId}
                            size="sm"
                            className={
                              agentRailCollapsed
                                ? isSelected
                                  ? "@3xl:h-8 @3xl:w-8 @3xl:rounded-control @3xl:ring-0"
                                  : "@3xl:h-8 @3xl:w-8 @3xl:rounded-control"
                                : ""
                            }
                          />
                          <span
                            aria-hidden="true"
                            className={`absolute -bottom-0.5 -right-0.5 h-2 w-2 rounded-full ring-1 ring-white dark:ring-zinc-900 ${
                              agentRailCollapsed ? "@3xl:h-2.5 @3xl:w-2.5 @3xl:ring-2" : ""
                            } ${statusMeta.dotClass}`}
                          />
                        </span>
                        <div
                          className={`min-w-0 flex-1 ${
                            agentRailCollapsed ? "@3xl:hidden" : ""
                          }`}
                        >
                          <div className="flex items-center justify-between gap-1.5">
                            <h2 className="max-w-[132px] truncate text-xs font-semibold leading-tight @3xl:max-w-none">
                              {getAgentDisplayName(binding.agentId, binding.name)}
                            </h2>
                            <span className="shrink-0 rounded bg-black/[0.05] px-1 py-0.5 text-label-xs font-medium tabular-nums text-zinc-500 dark:bg-white/[0.08] dark:text-zinc-400">
                              {libraryLoading ? (
                                <span className="skeleton inline-block h-2.5 w-3 rounded align-middle" />
                              ) : (
                                exposed.length
                              )}
                            </span>
                          </div>
                          <div className="mt-0.5 hidden items-center gap-1 truncate text-label-xs text-zinc-500 dark:text-zinc-400 @3xl:flex">
                            <span className="shrink-0">
                              {WIRE_PROTOCOL_META[binding.protocol]?.label ?? binding.protocol}
                            </span>
                            <span>·</span>
                            <span className="truncate">
                              {libraryLoading
                                ? t("agents.ui.reading")
                                : defModel
                                  ? shortModelLabel(defModel.displayName)
                                  : statusMeta.label}
                            </span>
                          </div>
                        </div>
                        <span className="sr-only">{statusMeta.label}</span>
                        </button>
                      </Tooltip>

                      {binding.status === "drifted" && (
                        <button
                          type="button"
                          aria-label={t("agents.ui.viewDiffFix")}
                          title={t("agents.ui.viewDiffFix")}
                          onClick={() => {
                            setSelectedAgentId(binding.agentId);
                            setDiffModal({
                              binding,
                              actionKind: "repair",
                              nextPoolIds: binding.mountedPoolIds,
                              mountedPoolNames: binding.mountedPoolIds
                                .map((id) => pools.find((p) => p.id === id)?.name)
                                .filter((n): n is string => Boolean(n)),
                              beforeText: binding.beforeSnippet,
                              afterText: binding.afterSnippet,
                            });
                          }}
                          className={`inline-flex shrink-0 items-center justify-center gap-1 rounded-md border border-amber-500/30 tone-warn tone-interactive px-1.5 py-0.5 text-label-xs font-semibold transition dark:border-amber-400/30 @3xl:w-full @3xl:py-1 @3xl:text-label-xs ${
                            agentRailCollapsed ? "@3xl:hidden" : ""
                          }`}
                        >
                          <Wrench className="h-2.5 w-2.5 @3xl:h-3 @3xl:w-3" aria-hidden="true" />
                          <span className="@3xl:hidden">{t("agents.ui.fix")}</span>
                          <span className="hidden @3xl:inline">
                            {t("agents.ui.viewDiffFix")}
                          </span>
                        </button>
                      )}
                    </section>
                  );
                });
              })()}
            </div>

            {onOpenPluginSettings && (
              <div className="shrink-0 border-l border-zinc-200/80 pl-2 dark:border-zinc-800 @3xl:border-l-0 @3xl:border-t @3xl:pl-0 @3xl:pt-2">
                <Tooltip
                  disabled={!agentRailCollapsed}
                  side="right"
                  content={t("agents.ui.pluginManageExtend")}
                >
                  <button
                    type="button"
                    onClick={onOpenPluginSettings}
                    title={agentRailCollapsed ? undefined : t("agents.ui.goPluginManage")}
                    className={`inline-flex w-full items-center gap-1.5 rounded-lg border border-dashed border-zinc-300 bg-zinc-50/70 px-2 py-1.5 text-xs font-medium text-zinc-700 transition hover:border-brand-500/70 hover:bg-brand-50/50 hover:text-brand-900 dark:border-zinc-700 dark:bg-zinc-900/40 dark:text-zinc-200 dark:hover:border-brand-400/60 dark:hover:bg-brand-500/10 dark:hover:text-brand-100 ${
                      agentRailCollapsed
                        ? "@3xl:mx-auto @3xl:h-10 @3xl:w-11 @3xl:justify-center @3xl:rounded-xl @3xl:px-0 @3xl:py-0"
                        : "@3xl:justify-center"
                    }`}
                  >
                    <Puzzle
                      className={
                        agentRailCollapsed
                          ? "h-3.5 w-3.5 shrink-0 @3xl:h-[18px] @3xl:w-[18px]"
                          : "h-3.5 w-3.5 shrink-0"
                      }
                      aria-hidden="true"
                    />
                    <span className={agentRailCollapsed ? "@3xl:hidden" : ""}>
                      <span className="@3xl:hidden">{t("agents.ui.pluginTab")}</span>
                      <span className="hidden @3xl:inline">
                        {t("agents.ui.pluginManageExtend")}
                      </span>
                    </span>
                  </button>
                </Tooltip>
              </div>
            )}
          </div>
        </aside>

      {/* 当前选中 Agent 的固定顶栏 + 固定订阅工具栏 + 独立滚动工作区 */}
      {activeBinding && (
        <section
          aria-label={t("agents.ui.workspaceTitle", { name: activeBinding.name })}
          className="@container/studio flex min-h-0 min-w-0 flex-1 flex-col bg-white dark:bg-zinc-900/90"
        >
          {/* A. 固定顶栏：Agent 身份、自适应单排主操作与底边下划线 3 分区 Tab */}
          <section className="shrink-0 border-b border-zinc-200/80 bg-white px-3.5 pt-2 dark:border-zinc-800 dark:bg-zinc-900">
            <div className="flex items-center justify-between gap-2">
              <div className="flex min-w-0 flex-1 items-center gap-2">
                <AgentBrandIcon agentId={activeBinding.agentId} size="sm" />
                <div className="min-w-0 flex-1">
                  <div className="flex min-w-0 items-center gap-1.5">
                    <h2 className="truncate text-sm font-semibold text-zinc-900 dark:text-zinc-100">
                      {activeBinding.name}
                    </h2>
                    <span className="hidden shrink-0 font-mono text-label-xs text-zinc-400 @xl/studio:inline">
                      v{activeBinding.version}
                    </span>
                    {libraryLoading ? (
                      <span className="badge badge-neutral">
                        {t("agents.ui.readingShort")}
                      </span>
                    ) : (
                      renderStatusBadge(activeBinding.status, true)
                    )}
                    <span
                      className={`badge hidden shrink-0 @lg/studio:inline-flex ${WIRE_PROTOCOL_META[activeBinding.protocol]?.badgeClass ?? "badge-neutral"}`}
                    >
                      {WIRE_PROTOCOL_META[activeBinding.protocol]?.label ?? activeBinding.protocol}
                    </span>
                  </div>
                  <div className="mt-0.5 flex items-center gap-2 truncate text-label-xs text-zinc-500 dark:text-zinc-400">
                    <code className="truncate font-mono">{activeBinding.configPath}</code>
                    {activeBinding.lastHitAt && (
                      <span className="hidden shrink-0 @2xl/studio:inline">
                        {t("agents.ui.recentCall")}{activeBinding.lastHitAt}
                      </span>
                    )}
                  </div>
                </div>
              </div>

              <div className="flex shrink-0 items-center gap-1.5">
                <button
                  type="button"
                  title={t("agents.ui.previewConfigDiff")}
                  aria-label={t("agents.ui.previewConfigDiff")}
                  onClick={() =>
                    setDiffModal({
                      binding: activeBinding,
                      actionKind: "preview",
                      mountedPoolNames: activeBinding.mountedPoolIds
                        .map((id) => pools.find((p) => p.id === id)?.name)
                        .filter((n): n is string => Boolean(n)),
                      defaultModelDisplay: defaultExposedItem?.displayName ?? null,
                      beforeText: activeBinding.beforeSnippet,
                      afterText: activeBinding.afterSnippet,
                    })
                  }
                  className="btn btn-xs btn-secondary gap-1"
                >
                  <FileCode2 className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  <span className="hidden @lg/studio:inline">
                    {t("agents.ui.previewDiffShort")}
                  </span>
                </button>

                {activeBinding.status === "drifted" ? (
                  <button
                    type="button"
                    title={t("agents.repairAndDiffBtn")}
                    aria-label={t("agents.repairAndDiffBtn")}
                    onClick={() =>
                      setDiffModal({
                        binding: activeBinding,
                        actionKind: "repair",
                        nextPoolIds: activeBinding.mountedPoolIds,
                        mountedPoolNames: activeBinding.mountedPoolIds
                          .map((id) => pools.find((p) => p.id === id)?.name)
                          .filter((n): n is string => Boolean(n)),
                        beforeText: activeBinding.beforeSnippet,
                        afterText: activeBinding.afterSnippet,
                      })
                    }
                    className="btn btn-xs btn-primary gap-1"
                  >
                    <Wrench className="h-3 w-3 shrink-0" aria-hidden="true" />
                    <span className="hidden @lg/studio:inline">{t("agents.repairAndDiffBtn")}</span>
                  </button>
                ) : activeBinding.agentId === "opencode" ? (
                  <span
                    className="hidden text-label-xs text-zinc-400 @lg/studio:inline"
                    title={t("agents.ui.opencodeTerminalHint")}
                  >
                    {t("agents.ui.nextLaunch")}
                  </span>
                ) : !activeBinding.installed ? (
                  <span
                    className="hidden text-label-xs text-zinc-400 @lg/studio:inline"
                    title={t("agents.ui.clientNotInstalled")}
                  >
                    {t("agents.ui.notInstalled")}
                  </span>
                ) : (
                  <button
                    type="button"
                    onClick={() => void restartAgentClient(activeBinding.agentId)}
                    disabled={restartingAgentId === activeBinding.agentId}
                    aria-busy={restartingAgentId === activeBinding.agentId}
                    title={t("agents.ui.reloadForConfig", {
                      action: activeBinding.running
                        ? t("agents.ui.restart")
                        : t("agents.ui.start"),
                      name: activeBinding.name,
                    })}
                    aria-label={t("agents.ui.reloadAria", {
                      action: activeBinding.running
                        ? t("agents.ui.restart")
                        : t("agents.ui.start"),
                      name: activeBinding.name,
                    })}
                    className="btn btn-xs btn-sky-soft gap-1 disabled:cursor-not-allowed disabled:opacity-60"
                  >
                    <RotateCcw
                      className={`h-3 w-3 shrink-0 ${restartingAgentId === activeBinding.agentId ? "animate-spin" : ""}`}
                      aria-hidden="true"
                    />
                    <span className="hidden @lg/studio:inline">
                      {restartingAgentId === activeBinding.agentId
                        ? t("common.processing")
                        : activeBinding.running
                          ? t("agents.ui.restart")
                          : t("agents.ui.start")}
                    </span>
                  </button>
                )}

                <OverflowMenu
                  label={t("agents.ui.moreActionsAria", { name: activeBinding.name })}
                  items={[
                    ...(activeBinding.mountedPoolIds.length > 0
                      ? [
                          {
                            label: t("agents.ui.unbindAllRestore"),
                            icon: Unlink,
                            danger: true,
                            onSelect: () => openDiffForMountChange(activeBinding, []),
                          },
                        ]
                      : []),
                    {
                      label: t("agents.ui.forceClearWrites"),
                      icon: Trash2,
                      danger: true,
                      onSelect: () =>
                        setClearConfirm({ mode: "force", agentId: activeBinding.agentId }),
                    },
                  ]}
                />
              </div>
            </div>

            {activeBinding.status === "drifted" && activeBinding.driftReason && (
              <div className="mt-1.5 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-amber-500/35 tone-warn px-3 py-1.5 text-xs">
                <div className="flex items-start gap-2">
                  <ShieldAlert className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  <span>{activeBinding.driftReason}</span>
                </div>
              </div>
            )}

            {activeBinding.status === "needs_restart" && activeBinding.restartHint && (
              <div className="mt-1.5 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-sky-500/30 tone-info px-3 py-1.5 text-xs">
                <span>{activeBinding.restartHint}</span>
              </div>
            )}

            {activeBinding.proxyWarning && (
              <div className="mt-1.5 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-amber-500/30 tone-warn px-3 py-1.5 text-xs">
                <span>{activeBinding.proxyWarning}</span>
                <button
                  type="button"
                  onClick={() => copyText("noproxy", noProxyCmd)}
                  className="btn btn-xs btn-secondary shrink-0 gap-1"
                >
                  {copiedId === "noproxy" ? (
                    <Check className="h-3 w-3 text-emerald-500" aria-hidden="true" />
                  ) : (
                    <Copy className="h-3 w-3" aria-hidden="true" />
                  )}
                  {t("agents.ui.copyNoProxy")}
                </button>
              </div>
            )}

            {/* 3 分区二级导航 Tab（贴底边下划线 + 右侧全部方案与插件入口） */}
            <div className="mt-1.5 flex flex-wrap items-center justify-between gap-2 border-t border-zinc-100 pt-0.5 dark:border-zinc-800/80">
              <div
                ref={subTabListRef}
                role="tablist"
                aria-label={t("agents.subTabsAria")}
                onKeyDown={subTabRoving.onKeyDown}
                className="relative -mb-px flex flex-wrap items-center gap-1"
              >
                {subTabIndicator.ready && (
                  <span
                    aria-hidden="true"
                    style={{
                      transform: `translateX(${subTabIndicator.left}px)`,
                      width: subTabIndicator.width,
                    }}
                    className="pointer-events-none absolute bottom-0 left-0 h-0.5 rounded-full bg-brand-600 transition-[transform,width] duration-200 ease-[var(--ease-soft)] dark:bg-brand-400"
                  />
                )}
                <button
                  type="button"
                  role="tab"
                  id="agents-tab-models"
                  data-tab-key="models"
                  aria-selected={subTab === "models"}
                  tabIndex={subTabRoving.tabIndexFor("models")}
                  onClick={() => setSubTab("models")}
                  className={`inline-flex items-center gap-1.5 border-b-2 border-transparent px-3 py-1.5 text-xs font-medium transition-colors ${
                    subTab === "models"
                      ? "text-brand-700 dark:text-brand-300"
                      : "text-zinc-500 hover:text-zinc-800 dark:text-zinc-400 dark:hover:text-zinc-200"
                  }`}
                >
                  <Sparkles className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>{t("agents.tabModels")}</span>
                  <span className="text-label-xs tabular-nums opacity-70">
                    {activeExposedModels.length}
                  </span>
                </button>

                <button
                  type="button"
                  role="tab"
                  id="agents-tab-scheduling"
                  data-tab-key="scheduling"
                  aria-selected={subTab === "scheduling"}
                  tabIndex={subTabRoving.tabIndexFor("scheduling")}
                  onClick={() => setSubTab("scheduling")}
                  className={`inline-flex items-center gap-1.5 border-b-2 border-transparent px-3 py-1.5 text-xs font-medium transition-colors ${
                    subTab === "scheduling"
                      ? "text-brand-700 dark:text-brand-300"
                      : "text-zinc-500 hover:text-zinc-800 dark:text-zinc-400 dark:hover:text-zinc-200"
                  }`}
                >
                  <Crown className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>{t("agents.tabScheduling")}</span>
                  <span className="text-label-xs tabular-nums opacity-70">
                    {toolAccounts.filter((a) => a.enabled).length}/{toolAccounts.length}
                  </span>
                </button>

                <button
                  type="button"
                  role="tab"
                  id="agents-tab-connection"
                  data-tab-key="connection"
                  aria-selected={subTab === "connection"}
                  tabIndex={subTabRoving.tabIndexFor("connection")}
                  onClick={() => setSubTab("connection")}
                  className={`inline-flex items-center gap-1.5 border-b-2 border-transparent px-3 py-1.5 text-xs font-medium transition-colors ${
                    subTab === "connection"
                      ? "text-brand-700 dark:text-brand-300"
                      : "text-zinc-500 hover:text-zinc-800 dark:text-zinc-400 dark:hover:text-zinc-200"
                  }`}
                >
                  <SlidersHorizontal className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>{t("agents.ui.connectionSettings")}</span>
                </button>
              </div>

              {(subTab === "models" || subTab === "scheduling") && (() => {
                const globalItems =
                  subTab === "models"
                    ? [
                        ...(configuredToolIds.length > 1
                          ? [
                              {
                                label: t("agents.ui.syncAllSubscriptions", {
                                  count: configuredToolIds.length,
                                }),
                                icon: CopyCheck,
                                onSelect: () =>
                                  syncAllToolModelPlansToAllAgents(activeBinding.agentId),
                              },
                            ]
                          : []),
                        ...modelPlanGlobalSources.map((source) => ({
                          label: t("agents.ui.copyAllFrom", {
                            name: source.name,
                            count: source.toolCount,
                          }),
                          icon: Copy,
                          onSelect: () =>
                            copyAgentAllToolModelPlans(source.agentId, activeBinding.agentId),
                        })),
                      ]
                    : [];
                if (globalItems.length === 0 && !onOpenPluginSettings) return null;
                return (
                  <div className="flex shrink-0 items-center gap-1.5 pb-1">
                    {globalItems.length > 0 && (
                      <OverflowMenu
                        display="text"
                        label={t("agents.ui.allPlans")}
                        items={globalItems}
                      />
                    )}
                    {onOpenPluginSettings && (
                      <button
                        type="button"
                        onClick={onOpenPluginSettings}
                        title={t("agents.ui.goPluginManageSubscriptions")}
                        className="inline-flex items-center gap-1 rounded-lg border border-dashed border-zinc-300 bg-zinc-50/70 px-2 py-1 text-xs font-medium text-zinc-600 transition hover:border-brand-500/70 hover:bg-brand-50/50 hover:text-brand-900 dark:border-zinc-700 dark:bg-zinc-900/50 dark:text-zinc-300 dark:hover:border-brand-400/60 dark:hover:bg-brand-500/10 dark:hover:text-brand-100"
                      >
                        <Puzzle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                        <span>{t("agents.ui.pluginTab")}</span>
                      </button>
                    )}
                  </div>
                );
              })()}
            </div>
          </section>

          {/* B0. Agent 级通用调度规则（作用于当前 Agent 下全部订阅工具与 API 厂商，位于工具切换栏上方） */}
          {subTab === "scheduling" &&
            (() => {
              const targetToolId = activeToolId ?? orderedToolIds[0] ?? "";
              return (
                <section
                  aria-label={t("agents.ui.agentSchedulingRulesTitle", {
                    name: activeBinding.name,
                  })}
                  className="shrink-0 border-b border-zinc-200/75 bg-zinc-50/55 px-3.5 py-2.5 dark:border-zinc-800/75 dark:bg-zinc-950/35"
                >
                  <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                        {t("agents.ui.agentSchedulingRulesTitle", { name: activeBinding.name })}
                      </span>
                      <span className="rounded-md border border-zinc-200/80 bg-white/80 px-2 py-0.5 text-label-xs text-zinc-500 dark:border-zinc-800 dark:bg-zinc-900/70 dark:text-zinc-400">
                        {t("agents.ui.agentSchedulingRulesHint")}
                      </span>
                    </div>

                    <div className="flex flex-wrap items-center gap-3 text-label-xs text-zinc-600 dark:text-zinc-400">
                      <label className="flex cursor-pointer items-center gap-1.5">
                        <input
                          type="checkbox"
                          checked={currentSkipActive}
                          disabled={!targetToolId}
                          onChange={(e) => {
                            if (!targetToolId) return;
                            updateAgentToolRoutingOptions(activeBinding.agentId, targetToolId, {
                              skipActiveClientAccount: e.target.checked,
                            });
                          }}
                          className="rounded border-zinc-300 text-brand-600 focus:ring-brand-500"
                        />
                        <span>{t("agents.ui.skipActiveClient")}</span>
                      </label>

                      <label className="flex items-center gap-1">
                        <span>{t("agents.ui.cooldown")}</span>
                        <select
                          aria-label={t("agents.ui.cooldownDuration")}
                          value={currentCooldownSec}
                          disabled={!targetToolId}
                          onChange={(e) => {
                            if (!targetToolId) return;
                            updateAgentToolRoutingOptions(activeBinding.agentId, targetToolId, {
                              cooldownSeconds: Number(e.target.value),
                            });
                          }}
                          className="field-input h-7 py-0 pl-2 font-mono text-label-xs"
                        >
                          <option value={30}>30s</option>
                          <option value={60}>60s</option>
                          <option value={90}>90s</option>
                          <option value={120}>120s</option>
                        </select>
                      </label>
                    </div>
                  </div>

                  <div className="space-y-1">
                    <div className="grid grid-cols-1 gap-1.5 @lg:grid-cols-2">
                      {AGENT_STRATEGY_OPTIONS.map((mode) => {
                        const active = currentStrategy === mode.id;
                        return (
                          <button
                            key={mode.id}
                            type="button"
                            aria-pressed={active}
                            disabled={!targetToolId}
                            onClick={() => {
                              if (!targetToolId) return;
                              updateAgentToolRoutingOptions(activeBinding.agentId, targetToolId, {
                                strategy: mode.id,
                              });
                            }}
                            className={`rounded-xl border px-3 py-1.5 text-xs font-medium transition disabled:opacity-45 ${
                              active
                                ? "border-brand-500 bg-brand-500/10 font-semibold text-brand-900 dark:border-brand-400 dark:text-brand-100"
                                : "border-zinc-200/80 bg-white/80 text-zinc-700 hover:bg-white dark:border-zinc-800 dark:bg-zinc-900/50 dark:text-zinc-300 dark:hover:bg-zinc-900/80"
                            }`}
                          >
                            {t(mode.shortLabelKey)}
                          </button>
                        );
                      })}
                    </div>
                    <p className="px-0.5 text-label-xs text-zinc-500 dark:text-zinc-400">
                      {t(activeStrategyDescKey)}
                    </p>
                  </div>
                </section>
              );
            })()}

          {/* B. 固定订阅工具切换栏（紧凑自动换行，零横向滚动、不随下方列表滚动） */}
          {(subTab === "models" || subTab === "scheduling") && renderToolSwitcher()}

          {/* C. 右侧独立滚动内容区（不论左侧栏收起或展开都能正常上下滚动） */}
          <div ref={panelScopeRef} className="min-h-0 flex-1 overflow-y-auto px-3.5 py-3">
          {/* 分区 1：模型配置（全宽订阅模型列表 + 底部实时预览） */}
          {subTab === "models" &&
            (activeToolId ? (
            <div
              role="tabpanel"
              id="agents-panel-models"
              aria-labelledby="agents-tab-models"
              data-view-root
              className="space-y-2.5"
            >
              {isApiProviderToolId(activeToolId) && toolAccounts.length === 0 && (
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-amber-500/30 tone-warn p-3 text-xs dark:border-amber-400/25">
                  <span>
                    {t("agents.ui.apiKeyMissingPrefix")}
                    {activeToolName}
                    {t("agents.ui.apiKeyMissingSuffix")}
                  </span>
                  {onNavigate && (
                    <button
                      type="button"
                      onClick={() => onNavigate(activeToolId)}
                      className="btn btn-xs btn-secondary shrink-0 gap-1"
                    >
                      {t("agents.ui.goAddKey")}
                      <ArrowRight className="h-3 w-3" aria-hidden="true" />
                    </button>
                  )}
                </div>
              )}
              <section
                aria-label={t("agents.ui.subscriptionModelPickerAria", {
                  tool: activeToolName,
                })}
                className="flex flex-col justify-between gap-2.5"
              >
                <div className="space-y-2.5">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex flex-wrap items-center gap-2">
                      <h3 className="text-sm font-semibold text-zinc-900 dark:text-zinc-100">
                        {t("agents.ui.subscriptionModelsWithTool", {
                          tool: activeToolName,
                        })}
                      </h3>
                      <span
                        className={`badge ${
                          modelSourceBadge.tone === "ok"
                            ? "border-emerald-500/30 tone-success"
                            : modelSourceBadge.tone === "info"
                              ? "border-sky-500/30 tone-info"
                              : "border-amber-500/30 tone-warn"
                        }`}
                        title={
                          modelSourceBadge.tone === "warn"
                            ? t("agents.ui.staticCatalogWarning")
                            : undefined
                        }
                      >
                        {modelSourceBadge.label}
                      </span>
                      <span
                        className="text-label-xs text-zinc-500 dark:text-zinc-400"
                        title={t("agents.ui.exposeHint", {
                          tool: activeToolId,
                          name: activeBinding.name,
                        })}
                      >
                        {t("agents.ui.checkedModels", {
                          count: enabledBareModelIds.length,
                          total: toolModelOptions.length,
                        })}
                      </span>
                    </div>

                    <div className="flex shrink-0 items-center gap-1.5">
                      {modelPlanCopySources.length > 0 && (
                        <OverflowMenu
                          display="text"
                          label={t("agents.ui.copyThisSubscription")}
                          items={modelPlanCopySources.map((source) => ({
                            label: t("agents.ui.sourceWithCount", {
                              name: source.name,
                              count: source.modelCount,
                            }),
                            icon: Copy,
                            onSelect: () =>
                              copyAgentToolModelPlan(
                                source.agentId,
                                activeBinding.agentId,
                                activeToolId
                              ),
                          }))}
                        />
                      )}
                      <button
                        type="button"
                        disabled={scopeNotSelectable || enabledBareModelIds.length === 0}
                        onClick={() =>
                          syncAgentToolModelPlanToAllAgents(activeBinding.agentId, activeToolId)
                        }
                        className="btn btn-xs btn-secondary gap-1 disabled:opacity-45"
                        title={t("agents.ui.syncThisHint")}
                      >
                        <CopyCheck className="h-3 w-3 text-brand-500" aria-hidden="true" />
                        {t("agents.ui.syncThis")}
                      </button>
                      {presetAvailable &&
                        modelSourceBadge.tone === "warn" &&
                        toolAccountsForScope[0] && (
                          <button
                            type="button"
                            onClick={() =>
                              applyAccountPresetModels(toolAccountsForScope[0].accountId)
                            }
                            className="btn btn-xs btn-primary gap-1"
                            title={t("agents.ui.applyPresetHint")}
                          >
                            <Sparkles className="h-3 w-3" aria-hidden="true" />
                            {t("agents.ui.applyPreset")}
                          </button>
                        )}
                      <button
                        type="button"
                        disabled={isRefreshingModels}
                        onClick={() => void refreshUpstreamModels()}
                        className="btn btn-xs btn-secondary gap-1"
                        title={t("agents.ui.refreshAllHint")}
                        aria-label={t("agents.ui.refreshAllTitle")}
                      >
                        <RefreshCw
                          className={`h-3 w-3 ${isRefreshingModels ? "animate-spin" : ""}`}
                          aria-hidden="true"
                        />
                        {t("agents.ui.refreshAll")}
                      </button>
                    </div>
                  </div>

                  {gatewayUnsupported && (
                    <div className="flex flex-wrap items-start gap-2 rounded-xl border border-amber-500/25 tone-warn px-3 py-2 text-label-xs leading-relaxed">
                      <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                      <span className="min-w-0 flex-1">
                        <strong className="font-medium">
                          {activeToolName} {t("agents.ui.gatewayUnsupported")}
                        </strong>
                        {gatewayUnsupportedReason(activeToolId)}
                        {t("agents.ui.catalogClientOnly")}
                      </span>
                    </div>
                  )}

                  {!gatewayUnsupported && scopeReadonly && activeToolId === "codearts" && (
                    <div className="flex flex-wrap items-start gap-2 rounded-xl border border-sky-500/25 tone-info px-3 py-2 text-label-xs leading-relaxed">
                      <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                      <span className="min-w-0 flex-1">
                        {t("agents.ui.codeartsReadonlyPrefix")}
                        <strong className="font-medium">
                          {t("agents.ui.codeartsReadonlyStrong")}
                        </strong>
                        {t("agents.ui.codeartsReadonlySuffix")}
                      </span>
                    </div>
                  )}

                  {/* 搜索、快速筛选与批量勾选合并为单条紧凑工作栏 */}
                  <div className="flex flex-wrap items-center gap-1.5 rounded-xl border border-zinc-200/70 bg-zinc-50/75 p-1.5 dark:border-zinc-800/80 dark:bg-zinc-950/45">
                    <div className="relative min-w-[150px] flex-1">
                      <Search
                        className="pointer-events-none absolute top-1/2 left-2.5 h-3.5 w-3.5 -translate-y-1/2 text-zinc-400"
                        aria-hidden="true"
                      />
                      <input
                        type="text"
                        aria-label={t("agents.searchModelsAria")}
                        value={modelSearch}
                        onChange={(e) => setModelSearch(e.target.value)}
                        placeholder={t("agents.searchModelsPlaceholder")}
                        className="field-input w-full bg-white py-1 pr-7 pl-8 focus:bg-white dark:bg-zinc-900/80"
                      />
                      {modelSearch && (
                        <button
                          type="button"
                          aria-label={t("common.clearSearch")}
                          onClick={() => setModelSearch("")}
                          className="absolute top-1/2 right-2 -translate-y-1/2 rounded p-1 text-zinc-400 hover:text-zinc-700 dark:hover:text-zinc-200"
                        >
                          <X className="h-3.5 w-3.5" aria-hidden="true" />
                        </button>
                      )}
                    </div>

                    <div
                      ref={modelFilterTrackRef}
                      role="group"
                      aria-label={t("agents.modelSectionAria", { name: activeToolName })}
                      className="segmented-track"
                    >
                      {modelFilterIndicator.ready && (
                        <span
                          aria-hidden="true"
                          className="segmented-thumb"
                          style={{
                            transform: `translateX(${modelFilterIndicator.left}px)`,
                            width: modelFilterIndicator.width,
                          }}
                        />
                      )}
                      {(
                        [
                          { id: "all", label: t("plugins.filterAll", { count: filterCounts.all }) },
                          { id: "checked", label: t("agents.selectedCountBtn", { count: filterCounts.checked }) },
                          { id: "low_rate", label: `${t("agents.selectFreeLow")} (${filterCounts.lowRate})` },
                          { id: "flagship", label: `${t("agents.ui.filterFlagship")} (${filterCounts.flagship})` },
                        ] as const
                      ).map((tab) => (
                        <button
                          key={tab.id}
                          type="button"
                          data-tab-key={tab.id}
                          aria-pressed={modelQuickFilter === tab.id}
                          onClick={() => setModelQuickFilter(tab.id)}
                          className={`relative z-[1] rounded-md px-2 py-1 text-label-xs font-medium transition-colors ${
                            modelQuickFilter === tab.id
                              ? "font-semibold text-zinc-900 dark:text-zinc-50"
                              : "text-zinc-600 hover:text-zinc-900 dark:text-zinc-400 dark:hover:text-zinc-100"
                          }`}
                        >
                          {tab.label}
                        </button>
                      ))}
                    </div>

                    <span
                      aria-hidden="true"
                      className="hidden h-4 w-px bg-zinc-200/80 @4xl:block dark:bg-zinc-800"
                    />

                    <div
                      role="toolbar"
                      aria-label={t("agents.ui.modelBulkToolbarAria")}
                      className="flex flex-wrap items-center gap-1"
                    >
                      <button
                        type="button"
                        disabled={scopeNotSelectable}
                        onClick={() => {
                          const pool =
                            modelSearch || modelQuickFilter !== "all"
                              ? filteredToolModels
                              : toolModelOptions;
                          selectAllAgentToolModels(
                            activeBinding.agentId,
                            activeToolId,
                            pool
                              .filter((m) => !splitModelTierId(m.id).tierKey)
                              .map((m) => m.id)
                          );
                        }}
                        className="btn btn-xs btn-ghost gap-1 text-zinc-700 hover:bg-white dark:text-zinc-200 dark:hover:bg-zinc-800"
                      >
                        <CheckSquare className="h-3 w-3 text-brand-600 dark:text-brand-400" aria-hidden="true" />
                        {t("agents.selectAllCurrent")}
                      </button>
                      <button
                        type="button"
                        disabled={scopeNotSelectable}
                        onClick={() =>
                          selectLowRateAgentToolModels(activeBinding.agentId, activeToolId)
                        }
                        className="btn btn-xs btn-ghost gap-1 text-zinc-700 hover:bg-white dark:text-zinc-200 dark:hover:bg-zinc-800"
                      >
                        <Flame className="h-3 w-3 text-emerald-500" aria-hidden="true" />
                        {t("agents.selectFreeLow")}
                      </button>
                      <button
                        type="button"
                        disabled={scopeNotSelectable}
                        onClick={() =>
                          invertAgentToolModels(
                            activeBinding.agentId,
                            activeToolId,
                            modelSearch || modelQuickFilter !== "all"
                              ? filteredToolModels.map((m) => m.id)
                              : undefined
                          )
                        }
                        className="btn btn-xs btn-ghost text-zinc-700 hover:bg-white dark:text-zinc-200 dark:hover:bg-zinc-800"
                      >
                        {t("agents.ui.invertSelection")}
                      </button>
                      <button
                        type="button"
                        disabled={scopeNotSelectable || enabledBareModelIds.length === 0}
                        onClick={() =>
                          clearAgentToolModels(activeBinding.agentId, activeToolId)
                        }
                        className="btn btn-xs btn-ghost text-rose-600 hover:bg-rose-50 disabled:opacity-45 dark:text-rose-400 dark:hover:bg-rose-950/40"
                      >
                        {t("agents.clearTool")}
                      </button>
                    </div>
                  </div>

                  {/* 双列宽松模型复选列表 */}
                  <div className="grid grid-cols-1 gap-1.5 @2xl:grid-cols-2">
                    {filteredToolModels.length === 0 ? (
                      toolModelOptions.length === 0 ? (
                        <div className="col-span-full flex flex-col items-center gap-2 rounded-xl border border-dashed border-zinc-200 py-8 text-center dark:border-zinc-800">
                          <span className="text-xs text-zinc-500 dark:text-zinc-400">
                            {activeToolName} {t("agents.ui.noCatalog")}
                          </span>
                          <span className="text-label-xs text-zinc-400">
                            {t("agents.ui.noCatalogHint")}
                          </span>
                          <div className="flex flex-wrap items-center justify-center gap-1.5">
                            {presetAvailable && toolAccountsForScope[0] && (
                              <button
                                type="button"
                                onClick={() =>
                                  applyAccountPresetModels(toolAccountsForScope[0].accountId)
                                }
                                className="btn btn-xs btn-primary gap-1"
                              >
                                <Sparkles className="h-3 w-3" aria-hidden="true" />
                                {t("agents.ui.applyPreset")}
                              </button>
                            )}
                          </div>
                        </div>
                      ) : (
                        <div className="col-span-full rounded-xl border border-dashed border-zinc-200 py-8 text-center text-xs text-zinc-400 dark:border-zinc-800">
                          {t("agents.ui.noMatchingModels")}
                        </div>
                      )
                    ) : (
                      (() => {
                        const groupedModels: Array<{
                          baseId: string;
                          items: typeof filteredToolModels;
                        }> = [];
                        const groupMap = new Map<string, (typeof groupedModels)[number]>();
                        for (const opt of filteredToolModels) {
                          const { baseId } = splitModelTierId(opt.id);
                          let grp = groupMap.get(baseId);
                          if (!grp) {
                            grp = { baseId, items: [] };
                            groupMap.set(baseId, grp);
                            groupedModels.push(grp);
                          }
                          grp.items.push(opt);
                        }

                        const isOptDefault = (optId: string) => {
                          const legacyFirstTool = activeAgentPool?.members.find(
                            (m) => m.enabled && m.supportedModels.includes(optId)
                          )?.toolId;
                          return (
                            Boolean(defaultExposedItem) &&
                            (defaultExposedItem!.modelId === formatScopedModelId(activeToolId, optId) ||
                              (splitScopedModelId(defaultExposedItem!.modelId).toolId === null &&
                                defaultExposedItem!.modelId === optId &&
                                legacyFirstTool === activeToolId))
                          );
                        };

                        return groupedModels.map((grp) => {
                          if (grp.items.length === 1) {
                            const opt = grp.items[0];
                            const checked = enabledModelSet.has(opt.id);
                            const isCurrentDefault = isOptDefault(opt.id);

                            return (
                              <div
                                key={opt.id}
                                className={`group flex items-center justify-between gap-2 rounded-xl border px-2.5 py-2 text-xs transition ${
                                  isCurrentDefault
                                    ? "border-amber-500/50 bg-amber-500/[0.07] dark:border-amber-400/40"
                                    : checked
                                      ? "border-brand-500/45 bg-brand-500/[0.04] dark:border-brand-400/40"
                                      : "border-zinc-200/80 bg-white hover:border-zinc-300 dark:border-zinc-800 dark:bg-zinc-900/60"
                                }`}
                              >
                                <button
                                  type="button"
                                  role="checkbox"
                                  aria-checked={checked}
                                  aria-label={t("agents.ui.selectModelAria", {
                                    model: opt.displayName,
                                  })}
                                  disabled={scopeNotSelectable}
                                  title={
                                    scopeNotSelectable
                                      ? gatewayUnsupported
                                        ? t("agents.ui.notGatewayRouted")
                                        : t("agents.ui.readonlyCredentials")
                                      : undefined
                                  }
                                  onClick={() => {
                                    const next = checked
                                      ? enabledBareModelIds.filter((id) => id !== opt.id)
                                      : [...enabledBareModelIds, opt.id];
                                    setAgentToolModels(activeBinding.agentId, activeToolId, next);
                                  }}
                                  className="flex min-w-0 flex-1 items-center gap-2 text-left"
                                >
                                  <span
                                    className={`flex h-4 w-4 shrink-0 items-center justify-center rounded border transition ${
                                      checked
                                        ? "border-brand-600 bg-brand-600 text-white dark:border-brand-400 dark:bg-brand-400 dark:text-zinc-950"
                                        : "border-zinc-300 bg-white dark:border-zinc-600 dark:bg-zinc-900"
                                    }`}
                                  >
                                    {checked && <Check className="h-3 w-3 animate-check-pop" aria-hidden="true" />}
                                  </span>

                                  <div className="min-w-0 flex-1">
                                    <div className="flex items-center justify-between gap-2">
                                      <span className="truncate font-mono text-body font-semibold text-zinc-900 dark:text-zinc-100">
                                        {opt.displayName}
                                      </span>
                                      {opt.isFree ? (
                                        <span className="shrink-0 text-label-xs font-semibold text-emerald-700 dark:text-emerald-300">
                                          {t("agents.ui.free")}
                                        </span>
                                      ) : typeof opt.creditMultiplier === "number" ? (
                                        <span
                                          className={`shrink-0 text-label-xs font-medium tabular-nums ${
                                            opt.creditMultiplier <= 0.2
                                              ? "text-sky-700 dark:text-sky-300"
                                              : "text-zinc-500 dark:text-zinc-400"
                                          }`}
                                        >
                                          {opt.creditMultiplier}×
                                        </span>
                                      ) : null}
                                    </div>
                                    <div className="mt-0.5 flex flex-wrap items-center gap-x-1.5 text-label-xs text-zinc-500 dark:text-zinc-400">
                                      <span>{opt.family}</span>
                                      {(() => {
                                        const spec = formatModelSpec(opt);
                                        const isTiered = hasDistinctContextTiers(opt);
                                        return spec ? (
                                          <span
                                            className={
                                              isTiered
                                                ? "font-medium tabular-nums text-violet-700 dark:text-violet-300"
                                                : "tabular-nums"
                                            }
                                            title={formatModelSpecTitle(opt) ?? spec}
                                          >
                                            · {spec}
                                          </span>
                                        ) : null;
                                      })()}
                                      {opt.source === "manual" ? (
                                        <span
                                          className="font-medium text-sky-700 dark:text-sky-300"
                                          title={t("agents.ui.sourceManualDesc")}
                                        >
                                          · {t("agents.ui.sourceManual")}
                                        </span>
                                      ) : opt.source === "preset" ? (
                                        <span
                                          className="font-medium text-indigo-700 dark:text-indigo-300"
                                          title={t("agents.ui.sourcePresetDesc")}
                                        >
                                          · {t("agents.ui.sourcePreset")}
                                        </span>
                                      ) : opt.source === "client" ? (
                                        <span
                                          className="font-medium text-teal-700 dark:text-teal-300"
                                          title={t("agents.ui.sourceClientDesc")}
                                        >
                                          · {t("agents.ui.sourceClient")}
                                        </span>
                                      ) : opt.source !== "live" && !allModelsUnprobed ? (
                                        <span
                                          className="font-medium text-amber-700 dark:text-amber-300"
                                          title={t("agents.ui.sourceCacheDesc")}
                                        >
                                          · {t("agents.ui.sourceUnprobed")}
                                        </span>
                                      ) : null}
                                    </div>
                                  </div>
                                </button>

                                {isCurrentDefault ? (
                                  <span className="inline-flex shrink-0 items-center gap-1 rounded-lg tone-warn px-2 py-1 text-label-xs font-semibold">
                                    <Star className="h-3 w-3 animate-check-pop fill-current" aria-hidden="true" />
                                    {t("agents.ui.defaultModel")}
                                  </span>
                                ) : (
                                  <button
                                    type="button"
                                    disabled={scopeNotSelectable}
                                    onClick={() =>
                                      setAgentDefaultToolModel(
                                        activeBinding.agentId,
                                        activeToolId,
                                        opt.id
                                      )
                                    }
                                    className="shrink-0 rounded-lg px-2 py-1 text-label-xs font-medium text-zinc-400 opacity-0 transition-[opacity,background-color,color] duration-150 group-hover:opacity-100 focus-visible:opacity-100 hover:bg-brand-500/10 hover:text-brand-700 disabled:opacity-40 disabled:hover:bg-transparent dark:text-zinc-500 dark:hover:text-brand-300"
                                  >
                                    {t("agents.ui.setDefault")}
                                  </button>
                                )}
                              </div>
                            );
                          }

                          // 多档位模型（例如标准 116K + MAX 1M）：合并为单张卡片，内嵌独立档位勾选与默认切换
                          const primaryOpt =
                            grp.items.find((o) => !splitModelTierId(o.id).tierKey) ?? grp.items[0];
                          const anyChecked = grp.items.some((o) => enabledModelSet.has(o.id));
                          const defaultTierOpt = grp.items.find((o) => isOptDefault(o.id));
                          const preferredDefaultOpt =
                            grp.items.find((o) => enabledModelSet.has(o.id)) ?? primaryOpt;

                          return (
                            <div
                              key={grp.baseId}
                              className={`group flex flex-col gap-1.5 rounded-xl border px-2.5 py-2 text-xs transition ${
                                defaultTierOpt
                                  ? "border-amber-500/50 bg-amber-500/[0.07] dark:border-amber-400/40"
                                  : anyChecked
                                    ? "border-brand-500/45 bg-brand-500/[0.04] dark:border-brand-400/40"
                                    : "border-zinc-200/80 bg-white hover:border-zinc-300 dark:border-zinc-800 dark:bg-zinc-900/60"
                              }`}
                            >
                              <div className="flex items-center justify-between gap-2">
                                <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                                  <span className="truncate font-mono font-semibold text-zinc-900 dark:text-zinc-100">
                                    {primaryOpt.displayName}
                                  </span>
                                  <span className="badge badge-neutral">
                                    {primaryOpt.family}
                                  </span>
                                  {primaryOpt.isFree ? (
                                    <span className="rounded tone-success px-1.5 py-0.5 text-label-xs font-medium">
                                      {t("agents.ui.free")}
                                    </span>
                                  ) : typeof primaryOpt.creditMultiplier === "number" ? (
                                    <span
                                      className={`rounded px-1.5 py-0.5 font-mono text-label-xs tabular-nums ${
                                        primaryOpt.creditMultiplier <= 0.2
                                          ? "tone-info"
                                          : "bg-zinc-100 text-zinc-600 dark:bg-zinc-800 dark:text-zinc-400"
                                      }`}
                                    >
                                      {primaryOpt.creditMultiplier}×
                                    </span>
                                  ) : null}
                                </div>

                                {defaultTierOpt ? (
                                  <span className="inline-flex shrink-0 items-center gap-1 rounded-lg tone-warn px-2 py-0.5 text-label-xs font-semibold">
                                    <Star className="h-3 w-3 animate-check-pop fill-current" aria-hidden="true" />
                                    {t("agents.ui.defaultModel")}
                                  </span>
                                ) : (
                                  <button
                                    type="button"
                                    disabled={scopeNotSelectable}
                                    onClick={() =>
                                      setAgentDefaultToolModel(
                                        activeBinding.agentId,
                                        activeToolId,
                                        preferredDefaultOpt.id
                                      )
                                    }
                                    className="shrink-0 rounded-lg px-2 py-0.5 text-label-xs font-medium text-zinc-400 transition hover:bg-brand-500/10 group-hover:text-brand-700 disabled:opacity-40 disabled:hover:bg-transparent dark:text-zinc-500 dark:group-hover:text-brand-300"
                                  >
                                    {t("agents.ui.setDefault")}
                                  </button>
                                )}
                              </div>

                              <div className="flex flex-wrap items-center gap-1.5">
                                {grp.items.map((tierOpt) => {
                                  const { tierKey } = splitModelTierId(tierOpt.id);
                                  const isMax = tierKey === "max";
                                  const checked = enabledModelSet.has(tierOpt.id);
                                  const isTierDefault = isOptDefault(tierOpt.id);
                                  const ctxLabel = formatTokenCount(tierOpt.contextWindow);
                                  const tierTitle = isMax
                                    ? t("agents.ui.tierMax")
                                    : t("agents.ui.tierStandard");
                                  const pillText = ctxLabel
                                    ? `${tierTitle} ${ctxLabel}`
                                    : tierTitle;

                                  return (
                                    <div key={tierOpt.id} className="inline-flex items-center gap-0.5">
                                      <button
                                        type="button"
                                        role="checkbox"
                                        aria-checked={checked}
                                        aria-label={t("agents.ui.selectModelAria", {
                                          model: tierOpt.displayName,
                                        })}
                                        disabled={scopeNotSelectable}
                                        title={formatModelSpecTitle(tierOpt)}
                                        onClick={() => {
                                          const next = checked
                                            ? enabledBareModelIds.filter((id) => id !== tierOpt.id)
                                            : [...enabledBareModelIds, tierOpt.id];
                                          setAgentToolModels(activeBinding.agentId, activeToolId, next);
                                        }}
                                        className={`inline-flex items-center gap-1 rounded-lg border px-2 py-1 text-label-xs font-medium transition ${
                                          checked
                                            ? isMax
                                              ? "border-violet-500/50 bg-violet-500/12 text-violet-900 dark:border-violet-400/50 dark:bg-violet-500/20 dark:text-violet-100"
                                              : "border-brand-500/50 tone-brand dark:border-brand-400/50"
                                            : "border-zinc-200/90 bg-zinc-50/70 text-zinc-600 hover:border-zinc-300 hover:bg-zinc-100 dark:border-zinc-700/80 dark:bg-zinc-800/60 dark:text-zinc-300 dark:hover:border-zinc-600 dark:hover:bg-zinc-700/70"
                                        }`}
                                      >
                                        <span
                                          className={`flex h-3.5 w-3.5 shrink-0 items-center justify-center rounded border transition ${
                                            checked
                                              ? isMax
                                                ? "border-violet-600 bg-violet-600 text-white dark:border-violet-400 dark:bg-violet-400 dark:text-zinc-950"
                                                : "border-brand-600 bg-brand-600 text-white dark:border-brand-400 dark:bg-brand-400 dark:text-zinc-950"
                                              : "border-zinc-300 bg-white dark:border-zinc-600 dark:bg-zinc-900"
                                          }`}
                                        >
                                          {checked && (
                                            <Check className="h-2.5 w-2.5 animate-check-pop" aria-hidden="true" />
                                          )}
                                        </span>
                                        <span className="tabular-nums">{pillText}</span>
                                        {isTierDefault && (
                                          <Star
                                            className="h-2.5 w-2.5 fill-amber-500 text-amber-500"
                                            aria-label={t("agents.ui.defaultTierShort")}
                                          />
                                        )}
                                      </button>
                                      {checked && !isTierDefault && defaultTierOpt && (
                                        <button
                                          type="button"
                                          disabled={scopeNotSelectable}
                                          title={t("agents.ui.setDefault")}
                                          aria-label={`${t("agents.ui.setDefault")} ${tierOpt.displayName}`}
                                          onClick={() =>
                                            setAgentDefaultToolModel(
                                              activeBinding.agentId,
                                              activeToolId,
                                              tierOpt.id
                                            )
                                          }
                                          className="rounded p-1 text-zinc-400 transition hover:bg-amber-500/15 hover:text-amber-600 dark:hover:text-amber-300"
                                        >
                                          <Star className="h-3 w-3" aria-hidden="true" />
                                        </button>
                                      )}
                                    </div>
                                  );
                                })}
                              </div>
                            </div>
                          );
                        });
                      })()
                    )}
                  </div>
                </div>
              </section>
            </div>
            ) : (
              <NoSubscriptionAssets
                agentName={activeBinding?.name ?? t("agents.ui.thisApp")}
                loading={libraryLoading}
                onNavigate={onNavigate}
              />
            ))}

          {/* 分区 2：账号调度（紧凑策略分段 + 主备顺位队列） */}
          {subTab === "scheduling" &&
            (activeToolId ? (
            <div
              role="tabpanel"
              id="agents-panel-scheduling"
              aria-labelledby="agents-tab-scheduling"
              data-view-root
              className="space-y-3"
            >
              {isApiProviderToolId(activeToolId) && toolAccounts.length === 0 && (
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-amber-500/30 tone-warn p-3 text-xs dark:border-amber-400/25">
                  <span>{t("agents.ui.apiKeyMissingScheduling")}</span>
                  {onNavigate && (
                    <button
                      type="button"
                      onClick={() => onNavigate(activeToolId)}
                      className="btn btn-xs btn-secondary shrink-0 gap-1"
                    >
                      {t("agents.ui.goAddKey")}
                      <ArrowRight className="h-3 w-3" aria-hidden="true" />
                    </button>
                  )}
                </div>
              )}
              <section
                aria-label={t("agents.ui.schedulingTitle", { tool: activeToolName })}
                className="flex flex-col gap-3.5"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div>
                    <div className="flex items-center gap-1.5">
                      <Crown className="h-4 w-4 text-amber-500" aria-hidden="true" />
                      <h3 className="text-sm font-semibold text-zinc-900 dark:text-zinc-100">
                        {activeToolName} {t("agents.ui.accountScheduling")}
                      </h3>
                      <span className="badge badge-info">
                        {t("agents.ui.enabledCount", {
                          enabled: toolAccounts.filter((a) => a.enabled).length,
                          total: toolAccounts.length,
                        })}
                      </span>
                    </div>
                    <p className="mt-0.5 text-label-xs text-zinc-500 dark:text-zinc-400">
                      {t("agents.ui.schedulingScopeHint")} {activeBinding.name}
                    </p>
                  </div>

                  <button
                    type="button"
                    disabled={toolAccounts.length === 0}
                    onClick={() =>
                      syncToolScheduleToAllAgents(activeBinding.agentId, activeToolId)
                    }
                    className="btn btn-xs btn-secondary gap-1 disabled:opacity-45"
                  >
                    <CopyCheck className="h-3 w-3 text-brand-500" aria-hidden="true" />
                    {t("agents.ui.syncAllAgents")}
                  </button>
                </div>

                {/* 账号批量操作 */}
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-zinc-200/80 bg-zinc-50/75 px-3 py-2 dark:border-zinc-800 dark:bg-zinc-950/45">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <button
                      type="button"
                      disabled={toolAccounts.length === 0}
                      onClick={() =>
                        setAllAgentToolAccountsEnabled(activeBinding.agentId, activeToolId, false)
                      }
                      className="btn btn-xs btn-secondary gap-1 disabled:opacity-45"
                    >
                      <Check className="h-3 w-3 text-emerald-500" aria-hidden="true" />
                      {t("agents.enableAll")}
                    </button>
                    <button
                      type="button"
                      disabled={toolAccounts.length === 0}
                      onClick={() =>
                        setAllAgentToolAccountsEnabled(activeBinding.agentId, activeToolId, true)
                      }
                      className="btn btn-xs btn-secondary gap-1 disabled:opacity-45"
                    >
                      <Square className="h-3 w-3 text-zinc-500" aria-hidden="true" />
                      {t("agents.enablePrimaryOnly")}
                    </button>
                    <button
                      type="button"
                      disabled={toolAccounts.length <= 1}
                      onClick={() =>
                        sortAgentToolAccountsByQuota(activeBinding.agentId, activeToolId)
                      }
                      className="btn btn-xs btn-secondary gap-1 disabled:opacity-45"
                    >
                      <ArrowDownWideNarrow className="h-3 w-3 text-sky-500" aria-hidden="true" />
                      {t("agents.ui.sortByQuota")}
                    </button>
                  </div>
                </div>

                {/* 有序同工具主备账号队列 */}
                <div className="grid grid-cols-1 gap-2 @2xl:grid-cols-2">
                  {toolAccounts.length === 0 ? (
                    <div className="col-span-full rounded-xl border border-dashed border-zinc-200 py-8 text-center text-xs text-zinc-400 dark:border-zinc-800">
                      {t("agents.ui.noAccountsImportedPrefix")} {activeToolName}{" "}
                      {t("agents.ui.noAccountsImportedSuffix")}
                    </div>
                  ) : (
                    toolAccounts.map((acc, idx) => {
                      const isPrimary = idx === 0;
                      const cooldownRemain =
                        acc.cooldownUntilMs && acc.cooldownUntilMs > nowMs
                          ? Math.ceil((acc.cooldownUntilMs - nowMs) / 1000)
                          : 0;
                      const isReadonlyCodeArts = acc.codeArtsMode === "client_readonly";

                      return (
                        <div
                          key={acc.accountId}
                          className={`rounded-xl border p-3 transition ${
                            isPrimary
                              ? "border-brand-500/50 bg-brand-500/[0.05] dark:border-brand-400/45"
                              : acc.enabled
                                ? "border-zinc-200/80 bg-white dark:border-zinc-800 dark:bg-zinc-900/60"
                                : "border-zinc-200/60 bg-zinc-50/70 opacity-70 dark:border-zinc-800/70 dark:bg-zinc-950/40"
                          }`}
                        >
                          <div className="flex flex-wrap items-start justify-between gap-2">
                            <div className="min-w-0 flex-1">
                              <div className="flex flex-wrap items-center gap-1.5">
                                <span
                                  className={`rounded-md px-1.5 py-0.5 text-label-xs font-semibold ${
                                    isPrimary
                                      ? "bg-brand-700 text-white dark:bg-brand-400 dark:text-zinc-950"
                                      : "bg-zinc-200/80 text-zinc-700 dark:bg-zinc-800 dark:text-zinc-300"
                                  }`}
                                >
                                  {isPrimary
                                    ? t("agents.ui.primaryAccount")
                                    : t("agents.ui.backupAccount", { index: idx + 1 })}
                                </span>
                                <span className="truncate text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                                  {acc.label}
                                </span>
                                <code className="text-label-xs text-zinc-400">{acc.uidMasked}</code>
                              </div>

                              <div className="mt-1.5 flex flex-wrap items-center gap-1.5 text-label-xs">
                                {acc.isActiveOnClient && (
                                  <span className="rounded tone-warn px-1.5 py-0.5">
                                    {t("agents.ui.mountedDesktop")}
                                  </span>
                                )}
                                {cooldownRemain > 0 && (
                                  <span className="rounded tone-danger px-1.5 py-0.5 font-medium">
                                    {t("agents.ui.coolingSeconds", {
                                      secs: cooldownRemain,
                                    })}
                                  </span>
                                )}
                                {isReadonlyCodeArts && (
                                  <span className="rounded tone-warn px-1.5 py-0.5">
                                    {t("agents.ui.readonlyClientCreds")}
                                  </span>
                                )}
                              </div>
                            </div>

                            <div className="flex shrink-0 items-center gap-1">
                              {!isPrimary && (
                                <button
                                  type="button"
                                  onClick={() =>
                                    promoteAgentToolPrimaryAccount(
                                      activeBinding.agentId,
                                      activeToolId,
                                      acc.accountId
                                    )
                                  }
                                  className="btn btn-xs btn-primary"
                                >
                                  {t("agents.ui.setPrimary")}
                                </button>
                              )}

                              {toolAccounts.length > 1 && (
                                <>
                                  <button
                                    type="button"
                                    aria-label={t("agents.ui.moveUpAria", { label: acc.label })}
                                    disabled={idx === 0}
                                    onClick={() =>
                                      reorderAgentToolAccount(
                                        activeBinding.agentId,
                                        activeToolId,
                                        acc.accountId,
                                        "up"
                                      )
                                    }
                                    className="rounded-lg border border-zinc-200 p-1 text-zinc-500 hover:bg-zinc-100 disabled:opacity-35 dark:border-zinc-700 dark:hover:bg-zinc-800"
                                  >
                                    <ArrowUp className="h-3 w-3" aria-hidden="true" />
                                  </button>
                                  <button
                                    type="button"
                                    aria-label={t("agents.ui.moveDownAria", { label: acc.label })}
                                    disabled={idx === toolAccounts.length - 1}
                                    onClick={() =>
                                      reorderAgentToolAccount(
                                        activeBinding.agentId,
                                        activeToolId,
                                        acc.accountId,
                                        "down"
                                      )
                                    }
                                    className="rounded-lg border border-zinc-200 p-1 text-zinc-500 hover:bg-zinc-100 disabled:opacity-35 dark:border-zinc-700 dark:hover:bg-zinc-800"
                                  >
                                    <ArrowDown className="h-3 w-3" aria-hidden="true" />
                                  </button>
                                </>
                              )}
                            </div>
                          </div>

                          <div className="mt-2.5 flex items-center justify-between gap-2 text-label-xs">
                            <div className="flex min-w-0 flex-1 items-center gap-2">
                              <div
                                className="ledger-meter w-20 shrink-0"
                                role="progressbar"
                                aria-valuenow={Math.round(acc.quotaPercent)}
                                aria-valuemin={0}
                                aria-valuemax={100}
                                aria-label={t("ledger.colWater")}
                              >
                                <i
                                  data-tone={
                                    acc.quotaPercent <= 15
                                      ? "critical"
                                      : acc.quotaPercent <= 35
                                        ? "low"
                                        : undefined
                                  }
                                  style={{ width: `${Math.min(100, Math.max(0, acc.quotaPercent))}%` }}
                                />
                              </div>
                              <span className="truncate font-mono text-label-xs tabular-nums text-zinc-500 dark:text-zinc-400">
                                {acc.quotaPercent}% ·{" "}
                                {acc.quotaTextKey
                                  ? t(
                                      acc.quotaTextKey as Parameters<typeof t>[0],
                                      acc.quotaTextParams ?? {}
                                    )
                                  : acc.quotaText}
                              </span>
                            </div>

                            <div className="flex shrink-0 items-center gap-1.5">
                              {isReadonlyCodeArts && (
                                <button
                                  type="button"
                                  onClick={() => authorizeCodeArtsIsolated(acc.accountId)}
                                  className="btn btn-xs btn-secondary"
                                >
                                  {t("agents.ui.issueOAuth")}
                                </button>
                              )}
                              {activeAgentPool && !acc.id.startsWith("cand-") && (
                                    cooldownRemain > 0 ? (
                                      <button
                                        type="button"
                                        onClick={() =>
                                          clearMemberCooldown(activeAgentPool.id, acc.id)
                                        }
                                        className="rounded-lg border border-emerald-500/40 px-1.5 py-0.5 text-label-xs font-medium text-emerald-700 hover:bg-emerald-500/10 dark:text-emerald-300"
                                      >
                                        {t("agents.ui.clearCooldown")}
                                      </button>
                                    ) : (
                                      <button
                                        type="button"
                                        onClick={() =>
                                          injectMemberCooldown(activeAgentPool.id, acc.id)
                                        }
                                        className="rounded-lg border border-zinc-200 px-1.5 py-0.5 text-label-xs text-zinc-500 hover:bg-zinc-100 dark:border-zinc-700 dark:hover:bg-zinc-800"
                                      >
                                        {t("agents.ui.tempCooldown")}
                                      </button>
                                    )
                                  )}

                                  <button
                                    type="button"
                                    aria-pressed={acc.enabled}
                                    onClick={() =>
                                      toggleAgentToolAccountEnabled(
                                        activeBinding.agentId,
                                        activeToolId,
                                        acc.accountId
                                      )
                                    }
                                    className={`rounded-lg px-2 py-0.5 text-label-xs font-medium transition ${
                                      acc.enabled
                                        ? "tone-success tone-interactive"
                                        : "bg-zinc-200 text-zinc-600 hover:bg-zinc-300 dark:bg-zinc-800 dark:text-zinc-400 dark:hover:bg-zinc-700"
                                    }`}
                                  >
                                    {acc.enabled
                                      ? t("agents.ui.participate")
                                      : t("agents.ui.disabledState")}
                                  </button>
                            </div>
                          </div>
                        </div>
                      );
                    })
                  )}
                </div>
              </section>
            </div>
            ) : (
              <NoSubscriptionAssets
                agentName={activeBinding?.name ?? t("agents.ui.thisApp")}
                loading={libraryLoading}
                onNavigate={onNavigate}
              />
            ))}

          {/* 分区 3：接入设置与通用端点 */}
          {subTab === "connection" && (
            <div
              role="tabpanel"
              id="agents-panel-connection"
              aria-labelledby="agents-tab-connection"
              data-view-root
              className="space-y-3.5"
            >
              <section className="surface-card space-y-3 p-4">
                <div>
                  <h3 className="text-sm font-semibold text-zinc-900 dark:text-zinc-100">
                    {activeBinding.name} {t("agents.ui.compatOptions")}
                  </h3>
                  <p className="mt-0.5 font-mono text-label-xs text-zinc-500 dark:text-zinc-400">
                    {activeBinding.configPath}
                  </p>
                </div>

                <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl bg-zinc-50 px-3 py-2.5 text-xs text-zinc-600 dark:bg-zinc-950/55 dark:text-zinc-400">
                  {activeBinding.agentId === "claude_desktop" && (
                    <label className="flex w-full cursor-pointer items-center justify-between gap-2">
                      <span>
                        {t("agents.ui.claudeIsolatedCopyPrefix")}{" "}
                        <code>mythos-qwitch-*</code>
                        {t("agents.ui.claudeIsolatedCopySuffix")}
                      </span>
                      <input
                        type="checkbox"
                        checked={Boolean(activeBinding.options.claudeIsolatedTwin)}
                        onChange={() =>
                          toggleAgentOption("claude_desktop", "claudeIsolatedTwin")
                        }
                        className="rounded border-zinc-300 text-brand-600 focus:ring-brand-500"
                      />
                    </label>
                  )}

                  {activeBinding.agentId === "codex_desktop" && (
                    <div className="flex w-full flex-wrap items-center justify-between gap-2">
                      <span className="flex items-center gap-1.5">
                        <ShieldCheck className="h-3.5 w-3.5 text-emerald-500" aria-hidden="true" />
                        {t("agents.ui.written")} <code>qwitch_models.json</code>
                        {t("agents.ui.codexPreserve")}
                      </span>
                    </div>
                  )}

                  {activeBinding.agentId === "dsh" && (
                    <span>
                      {t("agents.ui.dualCredentialCheck")}<code>.env</code>{" "}
                      {t("agents.ui.writtenDot")} <code>.credentials.yaml</code>{" "}
                      {activeBinding.options.dshDualCredsWritten ? (
                        <strong className="text-emerald-600 dark:text-emerald-400">
                          {t("agents.ui.synced")}
                        </strong>
                      ) : (
                        <strong className="text-amber-600 dark:text-amber-400">
                          {t("agents.ui.missingNeedsFix")}
                        </strong>
                      )}
                    </span>
                  )}

                  {activeBinding.agentId === "opencode" && (
                    <div className="flex w-full items-center justify-between gap-2">
                      <span>
                        {t("agents.ui.opencodeConfigFormatPrefix")} <code>opencode.jsonc</code>
                        {t("agents.ui.opencodeConfigFormatSuffix")}
                      </span>
                      <button
                        type="button"
                        onClick={() => toggleAgentOption("opencode", "opencodeSchemaVersion")}
                        className="chip border border-zinc-200 bg-white font-mono dark:border-zinc-700 dark:bg-zinc-800"
                      >
                        {activeBinding.options.opencodeSchemaVersion === "v1"
                          ? "v1 (provider)"
                          : "v2 (providers)"}
                      </button>
                    </div>
                  )}

                  {activeBinding.agentId === "mimo" && (
                    <div className="flex w-full flex-wrap items-center justify-between gap-2">
                      <span className="flex items-center gap-1.5">
                        <ShieldCheck className="h-3.5 w-3.5 text-emerald-500" aria-hidden="true" />
                        {t("agents.ui.written")} <code>mimocode.jsonc</code>
                        {t("agents.ui.managedNodesOnly")} <code>provider.qwitch</code>
                        {t("agents.ui.restartDesktopToApply")}
                      </span>
                    </div>
                  )}

                  {activeBinding.agentId === "zcode" && (
                    <div className="flex w-full flex-wrap items-center justify-between gap-2">
                      <span className="flex items-center gap-1.5">
                        <ShieldCheck className="h-3.5 w-3.5 text-emerald-500" aria-hidden="true" />
                        {t("agents.ui.written")} <code>config.json</code>
                        {t("agents.ui.managedNodesOnly")} <code>provider.qwitch</code>
                        {t("agents.ui.restartDesktopToApply")}
                      </span>
                    </div>
                  )}
                </div>
              </section>

              {/* 通用标准端点生成卡 */}
              <section className="surface-card p-4">
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <div className="flex items-center gap-2.5">
                    <AgentBrandIcon agentId="custom_endpoint" size="sm" />
                    <div>
                      <h3 className="text-sm font-semibold text-zinc-900 dark:text-zinc-100">
                        {t("agents.endpointGenericLabel")}
                      </h3>
                      <p className="text-label-xs text-zinc-500 dark:text-zinc-400">
                        {t("agents.ui.envVarHint")}
                      </p>
                    </div>
                  </div>

                  <div className="flex min-w-0 flex-wrap items-center gap-2">
                    <select
                      value={effectiveCustomWire}
                      onChange={(e) => setCustomModelWire(e.target.value)}
                      aria-label={t("agents.ui.exportEnvModelAria")}
                      className="field-input max-w-full min-w-0 font-mono"
                    >
                      {customExportModels.map((m) => (
                        <option key={m.wireId} value={m.wireId}>
                          {m.label} ({m.wireId})
                        </option>
                      ))}
                    </select>
                    <button
                      type="button"
                      onClick={() => copyText("customEnv", customEndpointContent)}
                      className="btn btn-sm btn-secondary gap-1.5"
                    >
                      {copiedId === "customEnv" ? (
                        <Check className="h-3.5 w-3.5 text-emerald-500" aria-hidden="true" />
                      ) : (
                        <Terminal className="h-3.5 w-3.5" aria-hidden="true" />
                      )}
                      {copiedId === "customEnv"
                        ? t("agents.ui.envCopied")
                        : t("agents.ui.copyEnv")}
                    </button>
                  </div>
                </div>

                <div className="mt-3 flex flex-wrap gap-1.5">
                  {(
                    [
                      ["env", t("agents.ui.presetShellEnv")],
                      ["cline", t("agents.ui.presetClineRoo")],
                      ["cursor", t("agents.ui.presetCursorWindsurf")],
                    ] as const
                  ).map(([id, label]) => (
                    <button
                      key={id}
                      type="button"
                      onClick={() => setCustomEndpointPreset(id)}
                      className={`chip ${customEndpointPreset === id ? "chip-active" : ""}`}
                    >
                      {label}
                    </button>
                  ))}
                </div>

                <pre className="mt-2.5 overflow-x-auto rounded-xl border border-zinc-200/80 bg-zinc-50 p-3 font-mono text-label-xs leading-relaxed text-zinc-700 dark:border-zinc-800 dark:bg-zinc-950 dark:text-zinc-300">
                  {customEndpointContent}
                </pre>
              </section>
            </div>
          )}
          </div>
        </section>
      )}
      </div>

      {diffModal && (
        <ConfigDiffModal
          open={Boolean(diffModal)}
          binding={diffModal.binding}
          actionKind={diffModal.actionKind}
          targetSummary={{
            mountedPoolNames: diffModal.mountedPoolNames,
            defaultModelDisplay: diffModal.defaultModelDisplay,
          }}
          beforeText={diffModal.beforeText}
          afterText={diffModal.afterText}
          onClose={() => setDiffModal(null)}
          onConfirm={
            diffModal.actionKind === "preview"
              ? undefined
              : () => {
                  if (diffModal.actionKind === "repair") {
                    return repairAgentDrift(diffModal.binding.agentId);
                  } else if (diffModal.actionKind === "unbind") {
                    unbindAgent(diffModal.binding.agentId);
                  } else if (
                    diffModal.actionKind === "update_mounts" &&
                    diffModal.nextPoolIds
                  ) {
                    updateAgentMountedPools(
                      diffModal.binding.agentId,
                      diffModal.nextPoolIds
                    );
                  }
                }
          }
        />
      )}

      <ConfirmDialog
        open={clearConfirm !== null}
        danger
        title={
          clearConfirm?.agentId
            ? t("agents.ui.forceClearThisAgent")
            : t("agents.ui.clearAllAgents")
        }
        description={
          clearConfirm?.agentId
            ? t("agents.ui.forceClearDesc")
            : t("agents.ui.clearAllDesc", { count: agentBindings.length })
        }
        confirmLabel={t("agents.ui.confirmClear")}
        onCancel={() => setClearConfirm(null)}
        onConfirm={() => {
          const target = clearConfirm;
          setClearConfirm(null);
          if (!target) return;
          if (target.agentId) {
            clearAgentWiring(target.agentId, target.mode);
          } else {
            clearAllAgentWiring(target.mode, false);
          }
        }}
      />

      <GatewayPortModal open={portModalOpen} onClose={() => setPortModalOpen(false)} />

    </div>
  );
}
