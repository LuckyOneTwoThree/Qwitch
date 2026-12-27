import { useEffect, useMemo, useRef, useState, lazy, Suspense } from "react";
import {
  AlertTriangle,
  ArrowRight,
  Check,
  CheckCircle2,
  ChevronDown,
  FileCode2,
  Layers,
  PanelLeftClose,
  PanelLeftOpen,
  Plus,
  Puzzle,
  RefreshCw,
  RotateCcw,
  Search,
  ShieldAlert,
  ShieldCheck,
  Star,
  Terminal,
  Trash2,
  Unlink,
  Wrench,
  X,
} from "lucide-react";
import type { NavSection } from "./types";
import { useOptionalQwitch } from "../../context/QwitchContext";
import {
  DEFAULT_PLAN_ID,
  useCooldownBoundaryMs,
  usePoolActions,
  usePoolAgentActivity,
  usePoolBindings,
  usePoolCandidates,
  usePoolGateway,
  usePoolGatewayBusy,
  usePoolGetters,
  usePoolPools,
  usePoolWorkspaceStatus,
} from "../../context/usePoolPrototypeStore";
import {
  WIRE_PROTOCOL_META,
  buildAgentConfigSnippets,
  buildLiveModelLabels,
  computeAgentExposedModels,
  computeExposedModelsByAgent,
  countPoolEnabledModels,
  groupExposedModelsByVendor,
  splitScopedModelId,
} from "../../domain/poolDomain";
import type { AccountPool, AgentBinding, AgentExposedModel, TargetAgentId } from "../../types/pool";
import { AgentBrandIcon, UpstreamMemberIcon } from "../../components/AgentBrandIcon";
import {
  formatModelIdForDisplay,
  getAgentDisplayName,
  getExposedVendorName,
  isApiProviderTool,
  useApiProviderBrandVersion,
  useExposedVendorNameVersion,
} from "../../domain/toolRegistry";
import { ConfirmDialog } from "../../components/ui/ConfirmDialog";
import { OverflowMenu } from "../../components/ui/OverflowMenu";
import { SegmentedControl } from "../../components/ui/SegmentedControl";
import { Tooltip } from "../../components/ui/Tooltip";
import { useViewScene } from "../../components/ui/gsap";
import { GatewayPortModal } from "../../components/gateway/GatewayPortModal";
import { ConfigDiffModal, type DiffActionKind } from "../../components/pool/ConfigDiffModal";
import { buildToolRailIds } from "./agentToolRail";
// 1800 行的调度方案工作区拆成独立 chunk：静态 import 会把整块打进 Agent 接入的 chunk，
// 违背「重界面独立 chunk」的既定方向。
const RoutingPlansWorkspace = lazy(async () => ({
  default: (await import("./RoutingPlansWorkspace")).RoutingPlansWorkspace,
}));
import { useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";

const AGENT_RAIL_COLLAPSED_KEY = "qwitch.agents.railCollapsed";
const AGENTS_WITH_COMPAT_OPTIONS = new Set([
  "claude_desktop",
  "codex_desktop",
  "dsh",
  "opencode",
  "mimo",
  "zcode",
  "hermes",
]);

function readAgentRailCollapsed(): boolean {
  try {
    return localStorage.getItem(AGENT_RAIL_COLLAPSED_KEY) === "true";
  } catch {
    return false;
  }
}

/**
 * 内置订阅工具的厂商名由品牌图标承担，标题只留模型名；
 * API 厂商没有品牌图标可认，剥掉前缀会让整张卡只剩一串内部 ID。
 */
function shortModelLabel(name: string, toolId?: string | null): string {
  if (toolId && isApiProviderTool(toolId)) return name;
  const parts = name.split(" · ");
  return parts.length > 1 ? parts.slice(1).join(" · ") : name;
}

/**
 * 接入标识的展示文案。
 *
 * `api_custom_<hash>/<model>` 是写进客户端配置的机器 ID，直接展示像乱码；
 * 这里把前缀换成厂商名、保留真实模型 ID，完整 wire ID 交给 title 兜底。
 */
function wireModelLabel(wireId: string): { text: string; full: string } {
  return { text: formatModelIdForDisplay(wireId), full: wireId };
}

type WorkspaceMode = "agents" | "plans";
type AgentRailFilter = "all" | "bound" | "attention";

interface DiffModalState {
  binding: AgentBinding;
  actionKind: DiffActionKind;
  nextPoolIds?: string[];
  mountedPoolNames: string[];
  defaultModelDisplay: string | null;
  beforeText: string;
  afterText: string;
}

export function AgentBindingsView({
  highlightAgentId,
  onOpenPluginSettings,
  onNavigate,
  active = true,
}: {
  highlightAgentId?: TargetAgentId | null;
  onOpenPluginSettings?: () => void;
  onNavigate?: (nav: NavSection) => void;
  active?: boolean;
}) {
  const { t } = useI18n();
  const qwitchCtx = useOptionalQwitch();
  const nowMs = useCooldownBoundaryMs();

  const { gateway } = usePoolGateway();
  const { gatewayBusy } = usePoolGatewayBusy();
  const { pools } = usePoolPools();
  const { candidates } = usePoolCandidates();
  const { agentBindings } = usePoolBindings();
  const { restartingAgentId, detectingAgents } = usePoolAgentActivity();
  const { isWorkspaceReady } = usePoolWorkspaceStatus();
  const {
    toggleGateway,
    toggleProxySimulation,
    detectAgentEnvironment,
    updateAgentMountedPools,
    setAgentDefaultModel,
    unbindAgent,
    clearAgentWiring,
    clearAllAgentWiring,
    repairAgentDrift,
    restartAgentClient,
    toggleAgentOption,
    createRoutingPlan,
    renameRoutingPlan,
    deletePool,
    bindAgentToPlan,
  } = usePoolActions();
  const { getPlanBoundAgents, getPlanConfiguredToolIds } = usePoolGetters();

  const viewRef = useRef<HTMLDivElement>(null);
  const detailScrollRef = useRef<HTMLElement>(null);
  const createPlanInputRef = useRef<HTMLInputElement>(null);
  const renamePlanInputRef = useRef<HTMLInputElement>(null);
  const [workspaceMode, setWorkspaceMode] = useState<WorkspaceMode>("agents");
  useViewScene(viewRef, active ? `agents-${workspaceMode}` : "inactive");
  const [selectedPlanId, setSelectedPlanId] = useState<string>(
    () => pools[0]?.id ?? DEFAULT_PLAN_ID
  );
  const [planTab, setPlanTab] = useState<"models" | "accounts">("models");

  const [selectedAgentId, setSelectedAgentId] = useState<TargetAgentId>(
    () => highlightAgentId ?? agentBindings[0]?.agentId ?? "claude_desktop"
  );
  const [railCollapsed, setRailCollapsed] = useState<boolean>(readAgentRailCollapsed);
  const [agentSearch, setAgentSearch] = useState("");
  const [agentFilter, setAgentFilter] = useState<AgentRailFilter>("all");

  const [customEndpointPreset, setCustomEndpointPreset] = useState<"env" | "cline" | "cursor">(
    "env"
  );
  const [customEndpointExpanded, setCustomEndpointExpanded] = useState(true);
  const [customModelWire, setCustomModelWire] = useState("");
  const [collapsedVendorGroups, setCollapsedVendorGroups] = useState<Set<string>>(new Set());
  const [copiedId, setCopiedId] = useState<string | null>(null);

  const [portModalOpen, setPortModalOpen] = useState(false);
  const [diffModal, setDiffModal] = useState<DiffModalState | null>(null);
  const [clearConfirm, setClearConfirm] = useState<{
    agentId?: TargetAgentId;
    mode: "restore" | "force";
  } | null>(null);

  const [planCreateModal, setPlanCreateModal] = useState<{
    open: boolean;
    name: string;
    mode: "blank" | "clone";
    sourcePoolId: string | null;
    bindAfterCreate: boolean;
  }>({
    open: false,
    name: "",
    mode: "blank",
    sourcePoolId: null,
    bindAfterCreate: false,
  });
  const [planRenameModal, setPlanRenameModal] = useState<{
    poolId: string;
    name: string;
  } | null>(null);
  const [planDeleteModal, setPlanDeleteModal] = useState<AccountPool | null>(null);

  useEffect(() => {
    if (highlightAgentId) {
      setWorkspaceMode("agents");
      setSelectedAgentId(highlightAgentId);
    }
  }, [highlightAgentId]);

  useEffect(() => {
    if (pools.length > 0 && !pools.some((p) => p.id === selectedPlanId)) {
      setSelectedPlanId(pools[0].id);
    }
  }, [pools, selectedPlanId]);

  useEffect(() => {
    try {
      localStorage.setItem(AGENT_RAIL_COLLAPSED_KEY, String(railCollapsed));
    } catch {
      // ignore storage errors
    }
  }, [railCollapsed]);

  useEffect(() => {
    if (detailScrollRef.current) {
      detailScrollRef.current.scrollTop = 0;
    }
  }, [selectedAgentId, workspaceMode]);

  const activeBinding = useMemo(
    () =>
      agentBindings.find((b) => b.agentId === selectedAgentId) ??
      agentBindings[0] ??
      null,
    [agentBindings, selectedAgentId]
  );

  const boundAgentCount = useMemo(
    () => agentBindings.filter((b) => b.mountedPoolIds.length > 0).length,
    [agentBindings]
  );

  const liveModelLabels = useMemo(
    () => buildLiveModelLabels(candidates),
    [candidates]
  );

  // 暴露模型的名字与对外 ID 会读模块级 API 厂商品牌注册表；注册表每次同步都会递增版本号，
  // 必须订阅并声明成依赖，否则厂商改名后这里会停在旧值（本组件被 memo 包住，父组件重渲染不会带它更新）。
  const apiBrandVersion = useApiProviderBrandVersion();
  // 后端下发的暴露模型厂商名映射同理：内容变化时版本号递增，厂商分组标题与模型名都要跟着刷新。
  const vendorNameVersion = useExposedVendorNameVersion();

  const exposedByAgent = useMemo(
    () => {
      void apiBrandVersion;
      void vendorNameVersion;
      return computeExposedModelsByAgent(agentBindings, pools, nowMs, liveModelLabels);
    },
    [agentBindings, apiBrandVersion, liveModelLabels, nowMs, pools, vendorNameVersion]
  );

  const activeExposedModels = useMemo(
    () => (activeBinding ? (exposedByAgent.get(activeBinding.agentId) ?? []) : []),
    [activeBinding, exposedByAgent]
  );

  const activeAgentPool = useMemo(() => {
    if (!activeBinding || activeBinding.mountedPoolIds.length === 0) return null;
    return pools.find((p) => p.id === activeBinding.mountedPoolIds[0]) ?? null;
  }, [activeBinding, pools]);

  // 厂商分组：只有单厂商时返回空数组，保持现有平铺形态
  const modelVendorGroups = useMemo(
    () => groupExposedModelsByVendor(activeExposedModels),
    [activeExposedModels]
  );

  const toggleVendorGroup = (groupKey: string) => {
    setCollapsedVendorGroups((prev) => {
      const next = new Set(prev);
      if (next.has(groupKey)) next.delete(groupKey);
      else next.add(groupKey);
      return next;
    });
  };

  const visibleToolIds = useMemo(() => {
    const enabledApiProviderIds = (qwitchCtx?.apiProviders ?? [])
      .filter((p) => p.enabled)
      .map((p) => p.id);
    const configuredToolIds = getPlanConfiguredToolIds(selectedPlanId);
    return buildToolRailIds({
      candidateToolIds: candidates.map((c) => c.toolId),
      enabledApiProviderIds,
      configuredToolIds,
    });
  }, [candidates, getPlanConfiguredToolIds, qwitchCtx?.apiProviders, selectedPlanId]);

  const filteredAgents = useMemo(() => {
    const q = agentSearch.trim().toLowerCase();
    return agentBindings.filter((b) => {
      if (agentFilter === "bound" && b.mountedPoolIds.length === 0) return false;
      if (
        agentFilter === "attention" &&
        b.status !== "drifted" &&
        b.status !== "paused_empty_plan" &&
        !b.restartHint
      )
        return false;
      if (!q) return true;
      const displayName = getAgentDisplayName(b.agentId, b.name).toLowerCase();
      return displayName.includes(q) || b.agentId.toLowerCase().includes(q);
    });
  }, [agentBindings, agentFilter, agentSearch]);

  const customExportModels = useMemo(() => {
    if (activeExposedModels.length > 0) {
      return activeExposedModels.map((m) => ({
        wireId: m.wireModelId,
        label: shortModelLabel(m.displayName, splitScopedModelId(m.modelId).toolId),
      }));
    }
    return [{ wireId: "default", label: "default" }];
  }, [activeExposedModels]);

  const effectiveCustomWire =
    customExportModels.some((m) => m.wireId === customModelWire)
      ? customModelWire
      : (customExportModels[0]?.wireId ?? "default");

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

  const copyTimerRef = useRef<number | null>(null);
  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
        copyTimerRef.current = null;
      }
    };
  }, []);

  const copyText = async (id: string, text: string) => {
    try {
      await navigator.clipboard?.writeText(text);
    } catch {
      return;
    }
    setCopiedId(id);
    if (copyTimerRef.current !== null) {
      window.clearTimeout(copyTimerRef.current);
    }
    copyTimerRef.current = window.setTimeout(() => {
      copyTimerRef.current = null;
      setCopiedId((prev) => (prev === id ? null : prev));
    }, 1800);
  };

  const openDiffModalForAgent = (
    binding: AgentBinding,
    actionKind: DiffActionKind,
    nextPoolIds?: string[]
  ) => {
    const targetPoolIds = nextPoolIds ?? binding.mountedPoolIds;
    const simulatedBinding: AgentBinding = {
      ...binding,
      mountedPoolIds: targetPoolIds,
    };
    const exposed = computeAgentExposedModels(simulatedBinding, pools);
    const snippets = buildAgentConfigSnippets(
      binding.agentId,
      targetPoolIds,
      binding.defaultModelKey,
      pools,
      gateway,
      binding.options,
      binding.status === "drifted"
    );
    const defaultItem = exposed.find((e) => e.isDefault) ?? exposed[0] ?? null;
    setDiffModal({
      binding,
      actionKind,
      nextPoolIds,
      mountedPoolNames: targetPoolIds
        .map((id) => pools.find((p) => p.id === id)?.name)
        .filter((n): n is string => Boolean(n))
        .map((n) => localizeBackendError(n)),
      defaultModelDisplay: defaultItem?.displayName ?? null,
      beforeText: snippets.beforeSnippet,
      afterText: snippets.afterSnippet,
    });
  };

  const openCreatePlanModal = (
    sourcePoolId?: string | null,
    options?: { bindAfterCreate?: boolean }
  ) => {
    const sourcePool = sourcePoolId ? pools.find((p) => p.id === sourcePoolId) : null;
    setPlanCreateModal({
      open: true,
      name: sourcePool ? `${localizeBackendError(sourcePool.name)}${t("agents.plan.copySuffix")}` : "",
      mode: sourcePool ? "clone" : "blank",
      sourcePoolId: sourcePool?.id ?? null,
      bindAfterCreate: options?.bindAfterCreate ?? workspaceMode === "agents",
    });
  };

  const submitCreatePlan = () => {
    const name = planCreateModal.name.trim();
    if (!name) {
      createPlanInputRef.current?.focus();
      return;
    }
    const sourceId =
      planCreateModal.mode === "clone" ? planCreateModal.sourcePoolId : null;
    const targetAgent =
      workspaceMode === "agents" && planCreateModal.bindAfterCreate && activeBinding
        ? activeBinding.agentId
        : null;
    setPlanCreateModal((prev) => ({ ...prev, open: false }));
    void createRoutingPlan(name, {
      sourcePoolId: sourceId,
      bindToAgentId: targetAgent,
    }).then((created) => {
      if (created) {
        setSelectedPlanId(created.id);
      }
    });
  };

  const submitRenamePlan = () => {
    if (!planRenameModal) return;
    const trimmed = planRenameModal.name.trim();
    if (!trimmed) {
      renamePlanInputRef.current?.focus();
      return;
    }
    renameRoutingPlan(planRenameModal.poolId, trimmed);
    setPlanRenameModal(null);
  };

  const jumpToPlanEditor = (poolId: string, tab: "models" | "accounts" = "models") => {
    setSelectedPlanId(poolId);
    setPlanTab(tab);
    setWorkspaceMode("plans");
  };

  const jumpToAgentDetail = (agentId: TargetAgentId) => {
    setSelectedAgentId(agentId);
    setWorkspaceMode("agents");
  };

  const libraryLoading = !isWorkspaceReady;

  // 生效模型卡片：平铺与厂商分组共用，保证点击设默认、星标、豆包徽标行为一致
  const renderEffectiveModelCard = (item: AgentExposedModel) => {
    const { toolId: itemToolId } = splitScopedModelId(item.modelId);
    const wireLabel = wireModelLabel(item.wireModelId);
    return (
      <button
        key={item.key}
        type="button"
        onClick={() => {
          if (activeBinding) setAgentDefaultModel(activeBinding.agentId, item.key);
        }}
        data-testid={`effective-model-${item.wireModelId}`}
        aria-pressed={item.isDefault}
        className={`flex items-center justify-between gap-2 rounded-xl border px-3 py-2 text-left transition ${
          item.isDefault
            ? "border-amber-300/80 bg-amber-50/60 dark:border-amber-700/60 dark:bg-amber-950/30"
            : "border-zinc-200/80 bg-zinc-50/50 hover:border-zinc-300 dark:border-zinc-800 dark:bg-zinc-900/40 dark:hover:border-zinc-700"
        }`}
      >
        <div className="flex min-w-0 items-center gap-2">
          <UpstreamMemberIcon toolId={itemToolId || "custom"} size="xs" />
          <div className="min-w-0">
            <div className="flex items-center gap-1.5">
              <span className="truncate text-xs font-medium text-zinc-900 dark:text-zinc-100">
                {shortModelLabel(item.displayName, itemToolId)}
              </span>
              {itemToolId === "doubaowork" && (
                // 在「给本 Agent 选启动默认模型」这一步再标一次：
                // 这里是用户真正把一个模型挂到 Claude Code / Codex 上的地方，
                // 也是「以为是普通订阅模型」最容易造成误用的入口。
                <span className="badge badge-warn shrink-0 text-[10px]">
                  {t("agents.ui.agentBackendBadge")}
                </span>
              )}
            </div>
            <div
              className="truncate font-mono text-[10px] text-zinc-500 dark:text-zinc-400"
              title={wireLabel.full}
            >
              {wireLabel.text}
            </div>
          </div>
        </div>
        <Star
          className={`h-3.5 w-3.5 shrink-0 ${
            item.isDefault
              ? "fill-amber-400 text-amber-500"
              : "text-zinc-300 dark:text-zinc-600"
          }`}
          aria-hidden="true"
        />
      </button>
    );
  };

  return (
    <div
      ref={viewRef}
      data-view-root
      className="flex min-h-0 flex-1 flex-col bg-white dark:bg-[var(--surface-card)] @3xl:h-full @3xl:overflow-hidden"
    >
      {/* Slim Flush Top Bar: Gateway Status | Dual-Workspace Switcher | Global Overflow */}
      <header className="flex shrink-0 flex-wrap items-center justify-between gap-2.5 border-b border-zinc-200/80 bg-zinc-50/80 px-4 py-2 dark:border-white/[0.06] dark:bg-zinc-950/60">
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            disabled={gatewayBusy}
            onClick={() => void toggleGateway()}
            className={`inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1 text-xs font-medium transition ${
              gateway.running
                ? "border-emerald-500/30 tone-success tone-interactive"
                : "border-zinc-200 bg-zinc-50 text-zinc-600 hover:bg-zinc-100 dark:border-zinc-800 dark:bg-zinc-900 dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-200"
            }`}
          >
            <span
              className={`h-2 w-2 rounded-full ${
                gateway.running ? "qwt-pulse-dot bg-emerald-500" : "bg-zinc-400"
              }`}
              aria-hidden="true"
            />
            <span>{t("agents.ui.localGateway")}</span>
          </button>

          <button
            type="button"
            onClick={() => setPortModalOpen(true)}
            className="rounded-lg border border-zinc-200/80 bg-zinc-50 px-2 py-1 font-mono text-label-xs text-zinc-700 transition hover:border-zinc-300 dark:border-zinc-800 dark:bg-zinc-900 dark:text-zinc-300 dark:hover:border-zinc-700"
          >
            :{gateway.port}
          </button>


          {gateway.globalProxyDetected && (
            <button
              type="button"
              onClick={toggleProxySimulation}
              className="inline-flex items-center gap-1 rounded-lg border border-amber-300/80 bg-amber-50 px-2 py-1 text-[11px] font-medium text-amber-800 dark:border-amber-800 dark:bg-amber-950/50 dark:text-amber-300"
            >
              <AlertTriangle className="h-3 w-3" aria-hidden="true" />
              <span>{t("agents.ui.proxyActiveBadge")}</span>
            </button>
          )}
        </div>

        {/* Prominent Dual-Workspace Switcher */}
        <SegmentedControl
          ariaLabel={t("agents.workspace.switcherAria")}
          value={workspaceMode}
          onChange={(val) => setWorkspaceMode(val as WorkspaceMode)}
          options={[
            {
              value: "agents",
              label: `${t("agents.workspace.agentsTab")} (${boundAgentCount}/${agentBindings.length})`,
            },
            {
              value: "plans",
              label: `${t("agents.workspace.plansTab")} (${pools.length})`,
            },
          ]}
        />

        <div className="flex items-center gap-1.5">
          <Tooltip content={t("agents.ui.redetectEnv")}>
            <button
              type="button"
              disabled={detectingAgents}
              onClick={() => void detectAgentEnvironment()}
              className="group btn btn-xs btn-ghost px-2"
              aria-label={t("agents.ui.redetectEnv")}
            >
              <RefreshCw
                className={`h-3.5 w-3.5 transition-transform duration-200 ${
                  detectingAgents ? "animate-spin" : "group-hover:rotate-[24deg]"
                }`}
                aria-hidden="true"
              />
            </button>
          </Tooltip>
          <OverflowMenu
            label={t("agents.ui.moreActionsAria", {
              name:
                workspaceMode === "agents"
                  ? t("agents.workspace.agentsTab")
                  : t("agents.workspace.plansTab"),
            })}
            items={[
              {
                label: t("agents.ui.clearAllAgents"),
                icon: Trash2,
                danger: true,
                onSelect: () => setClearConfirm({ mode: "restore" }),
              },
            ]}
          />
        </div>
      </header>

      {/* Workspace 1: Agent 接入 */}
      {workspaceMode === "agents" ? (
        <div
          data-testid="agents-workspace"
          className="flex min-h-0 flex-1 flex-col @3xl:flex-row @3xl:overflow-hidden"
        >
          {/* Left Collapsible Agent Rail */}
          <aside
            className={`flex w-full shrink-0 flex-col overflow-hidden border-b border-zinc-200/70 bg-zinc-50/55 transition-[width] duration-200 dark:border-white/[0.06] dark:bg-[var(--surface-sidebar)]/60 @3xl:h-full @3xl:border-r @3xl:border-b-0 ${
              railCollapsed ? "@3xl:w-[68px]" : "@3xl:w-[252px] @5xl:w-[272px]"
            }`}
          >
            <div
              className={`shrink-0 border-b border-zinc-200/60 dark:border-white/[0.06] ${
                railCollapsed ? "p-2" : "space-y-2 p-2.5"
              }`}
            >
              <div
                className={`flex items-center gap-1.5 ${
                  railCollapsed ? "justify-center" : "justify-between px-0.5"
                }`}
              >
                {!railCollapsed && (
                  <span className="text-xs font-semibold text-zinc-800 dark:text-zinc-200">
                    {t("agents.workspace.agentsRailTitle")}
                  </span>
                )}
                <Tooltip
                  content={
                    railCollapsed
                      ? t("agents.ui.expandRail")
                      : t("agents.ui.collapseRail")
                  }
                >
                  <button
                    type="button"
                    onClick={() => setRailCollapsed((v) => !v)}
                    aria-label={
                      railCollapsed
                        ? t("agents.ui.expandRail")
                        : t("agents.ui.collapseRail")
                    }
                    className={
                      railCollapsed
                        ? "inline-flex h-9 w-9 items-center justify-center rounded-lg text-zinc-500 transition hover:bg-zinc-200/65 hover:text-zinc-900 dark:text-zinc-400 dark:hover:bg-zinc-800/70 dark:hover:text-zinc-100"
                        : "btn btn-xs btn-ghost px-1.5"
                    }
                  >
                    {railCollapsed ? (
                      <PanelLeftOpen className="h-4 w-4" />
                    ) : (
                      <PanelLeftClose className="h-3.5 w-3.5" />
                    )}
                  </button>
                </Tooltip>
              </div>

              {!railCollapsed && (
                <>
                  <div className="relative">
                    <Search
                      className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-zinc-400"
                      aria-hidden="true"
                    />
                    <input
                      type="text"
                      value={agentSearch}
                      onChange={(e) => setAgentSearch(e.target.value)}
                      placeholder={t("agents.ui.searchAgentsPlaceholder")}
                      className="field-input w-full py-1 pl-8 pr-7 text-xs"
                    />
                    {agentSearch && (
                      <button
                        type="button"
                        onClick={() => setAgentSearch("")}
                        aria-label={t("common.clear")}
                        className="absolute right-2 top-1/2 -translate-y-1/2 text-zinc-400 transition-colors hover:text-zinc-600 dark:hover:text-zinc-300"
                      >
                        <X className="h-3 w-3" />
                      </button>
                    )}
                  </div>

                  <div className="flex items-center gap-1">
                    {(
                      [
                        ["all", t("agents.ui.filterAll")],
                        ["bound", t("agents.workspace.filterBound")],
                        ["attention", t("agents.workspace.filterAttention")],
                      ] as const
                    ).map(([key, label]) => (
                      <button
                        key={key}
                        type="button"
                        onClick={() => setAgentFilter(key)}
                        className={`chip flex-1 justify-center text-[11px] ${
                          agentFilter === key ? "chip-active" : ""
                        }`}
                      >
                        {label}
                      </button>
                    ))}
                  </div>
                </>
              )}
            </div>

            <div
              className={`min-h-0 max-h-60 flex-1 space-y-1.5 overflow-x-hidden overflow-y-auto @3xl:max-h-none ${
                railCollapsed ? "px-1.5 py-2" : "p-2"
              }`}
              role="listbox"
              aria-label={t("agents.workspace.agentsTab")}
            >
              {filteredAgents.map((binding) => {
                const isSelected = activeBinding?.agentId === binding.agentId;
                const displayName = getAgentDisplayName(binding.agentId, binding.name);
                const exposedCount = exposedByAgent.get(binding.agentId)?.length ?? 0;
                const boundPlan =
                  binding.mountedPoolIds.length > 0
                    ? pools.find((p) => p.id === binding.mountedPoolIds[0]) ?? null
                    : null;
                const statusDot =
                  binding.status === "drifted"
                    ? "bg-amber-500"
                    : binding.status === "paused_empty_plan"
                      ? "bg-sky-500"
                      : boundPlan
                        ? "bg-emerald-500"
                        : "bg-zinc-300 dark:bg-zinc-600";

                if (railCollapsed) {
                  const collapsedTip = `${displayName} · ${boundPlan ? localizeBackendError(boundPlan.name) : t("agents.plan.unboundOption")}`;
                  return (
                    <Tooltip key={binding.agentId} content={collapsedTip}>
                      <button
                        type="button"
                        role="option"
                        aria-selected={isSelected}
                        onClick={() => setSelectedAgentId(binding.agentId)}
                        className={`mx-auto flex h-12 w-12 items-center justify-center rounded-xl border transition ${
                          isSelected
                            ? "border-brand-400/80 bg-brand-50/75 shadow-2xs dark:border-brand-500/60 dark:bg-brand-950/40"
                            : "border-transparent hover:bg-zinc-200/55 dark:hover:bg-zinc-800/60"
                        }`}
                      >
                        <span className="relative inline-flex">
                          <AgentBrandIcon agentId={binding.agentId} size="md" />
                          <span
                            className={`absolute -bottom-0.5 -right-0.5 h-2.5 w-2.5 rounded-full ring-2 ring-white dark:ring-zinc-900 ${statusDot}`}
                          />
                        </span>
                      </button>
                    </Tooltip>
                  );
                }

                return (
                  <button
                    key={binding.agentId}
                    type="button"
                    role="option"
                    aria-selected={isSelected}
                    onClick={() => setSelectedAgentId(binding.agentId)}
                    data-testid={`agent-rail-item-${binding.agentId}`}
                    className={`relative w-full rounded-xl border px-2.5 py-2 text-left transition ${
                      isSelected
                        ? "qwt-rail-active border-brand-400/70 bg-brand-50/70 shadow-xs dark:border-brand-500/50 dark:bg-brand-950/35"
                        : "border-transparent bg-zinc-50/60 hover:border-zinc-200/80 hover:bg-zinc-100/80 dark:bg-zinc-900/45 dark:hover:border-zinc-800 dark:hover:bg-zinc-800/60"
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex min-w-0 items-center gap-2">
                        <AgentBrandIcon agentId={binding.agentId} size="xs" />
                        <span className="truncate text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                          {displayName}
                        </span>
                      </div>
                      <span
                        className={`h-2 w-2 shrink-0 rounded-full ${statusDot}`}
                        aria-hidden="true"
                      />
                    </div>

                    <div className="mt-1.5 flex items-center justify-between gap-1.5 text-[11px]">
                      <span
                        className={`truncate rounded-md px-1.5 py-0.5 font-medium ${
                          boundPlan
                            ? "bg-brand-100/70 text-brand-700 dark:bg-brand-950/70 dark:text-brand-300"
                            : "bg-zinc-200/70 text-zinc-500 dark:bg-zinc-800 dark:text-zinc-400"
                        }`}
                      >
                        {boundPlan ? localizeBackendError(boundPlan.name) : t("agents.plan.unboundOption")}
                      </span>
                      <span className="shrink-0 font-mono text-[10px] text-zinc-500 dark:text-zinc-400">
                        {exposedCount > 0 ? `${exposedCount}m` : "—"}
                      </span>
                    </div>
                  </button>
                );
              })}
            </div>

            {onOpenPluginSettings && (
              <div className="shrink-0 border-t border-zinc-200/60 p-2 dark:border-white/[0.06]">
                {railCollapsed ? (
                  <Tooltip content={t("agents.ui.managePlugins")}>
                    <button
                      type="button"
                      onClick={onOpenPluginSettings}
                      data-testid="agent-rail-plugins-btn"
                      aria-label={t("agents.ui.managePlugins")}
                      className="mx-auto flex h-10 w-10 items-center justify-center rounded-xl text-zinc-500 transition hover:bg-zinc-200/65 hover:text-zinc-900 dark:text-zinc-400 dark:hover:bg-zinc-800/70 dark:hover:text-zinc-100"
                    >
                      <Puzzle className="h-[18px] w-[18px]" aria-hidden="true" />
                    </button>
                  </Tooltip>
                ) : (
                  <button
                    type="button"
                    onClick={onOpenPluginSettings}
                    data-testid="agent-rail-plugins-btn"
                    className="flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-zinc-600 transition hover:bg-zinc-200/65 hover:text-zinc-900 dark:text-zinc-400 dark:hover:bg-zinc-800/70 dark:hover:text-zinc-100"
                  >
                    <span className="inline-flex items-center gap-2">
                      <Puzzle className="h-3.5 w-3.5" aria-hidden="true" />
                      <span>{t("agents.ui.managePlugins")}</span>
                    </span>
                    <ArrowRight className="h-3 w-3 opacity-50" aria-hidden="true" />
                  </button>
                )}
              </div>
            )}
          </aside>

          {/* Right Single Scrollable Agent Detail Pane (Zero Sub-tabs, Zero Model Checkboxes, Zero Account Queues) */}
          {activeBinding && (
            <section
              ref={detailScrollRef}
              className="@container min-h-0 min-w-0 flex-1 overflow-x-hidden bg-[var(--surface-canvas)] @3xl:overflow-y-auto"
              data-testid="agent-detail-panel"
            >
              {/* 内容列跟随详情区全宽：大屏下方案 / 模型网格自动增加列数，
                  不再用居中限宽列把内容缩成一条窄带。 */}
              <div className="w-full space-y-3 p-3.5 pb-6">
              {/* 1. Agent Header Bar */}
              <div className="surface-card space-y-2.5 p-3.5">
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="flex min-w-0 items-start gap-3">
                    <AgentBrandIcon agentId={activeBinding.agentId} size="md" />
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <h2 className="truncate text-base font-semibold text-zinc-900 dark:text-zinc-100">
                          {getAgentDisplayName(activeBinding.agentId, activeBinding.name)}
                        </h2>
                        {activeBinding.version && (
                          <span className="rounded bg-zinc-100 px-1.5 py-0.5 font-mono text-[10px] text-zinc-600 dark:bg-zinc-800 dark:text-zinc-400">
                            v{activeBinding.version}
                          </span>
                        )}
                        <span
                          className={`badge ${
                            activeBinding.status === "drifted"
                              ? "badge-warn"
                              : activeBinding.status === "paused_empty_plan"
                                ? "badge-info"
                                : activeAgentPool
                                  ? "badge-success"
                                  : "badge-neutral"
                          }`}
                        >
                          {activeBinding.status === "drifted"
                            ? t("agents.status.drift")
                            : activeBinding.status === "paused_empty_plan"
                              ? t("agents.status.pausedEmptyPlan")
                              : activeAgentPool
                                ? t("agents.status.bound")
                                : t("agents.status.unbound")}
                        </span>
                        <span className="badge badge-neutral font-mono">
                          {WIRE_PROTOCOL_META[activeBinding.protocol]?.label ??
                            activeBinding.protocol}
                        </span>
                      </div>
                      <p className="mt-1 truncate font-mono text-label-xs text-zinc-500 dark:text-zinc-400">
                        {activeBinding.configPath}
                      </p>
                    </div>
                  </div>

                  <div className="flex flex-wrap items-center gap-1.5">
                    <button
                      type="button"
                      onClick={() => openDiffModalForAgent(activeBinding, "preview")}
                      className="btn btn-xs btn-secondary gap-1"
                    >
                      <FileCode2 className="h-3.5 w-3.5" aria-hidden="true" />
                      {t("agents.ui.previewDiff")}
                    </button>

                    {activeBinding.status === "drifted" && (
                      <button
                        type="button"
                        onClick={() => openDiffModalForAgent(activeBinding, "repair")}
                        className="btn btn-xs btn-primary gap-1"
                      >
                        <Wrench className="h-3.5 w-3.5" aria-hidden="true" />
                        {t("agents.ui.repairDrift")}
                      </button>
                    )}

                    {(activeBinding.running || activeBinding.restartHint) && (
                      <button
                        type="button"
                        disabled={restartingAgentId === activeBinding.agentId}
                        onClick={() => void restartAgentClient(activeBinding.agentId)}
                        className="btn btn-xs btn-secondary gap-1"
                      >
                        <RotateCcw
                          className={`h-3.5 w-3.5 ${
                            restartingAgentId === activeBinding.agentId ? "animate-spin" : ""
                          }`}
                          aria-hidden="true"
                        />
                        {t("agents.ui.restartClient")}
                      </button>
                    )}

                    <OverflowMenu
                      label={t("agents.ui.agentActionsAria")}
                      items={[
                        {
                          label: t("agents.ui.unbindRestore"),
                          icon: Unlink,
                          onSelect: () => openDiffModalForAgent(activeBinding, "unbind", []),
                        },
                        {
                          label: t("agents.ui.forceClearThisAgent"),
                          icon: Trash2,
                          danger: true,
                          onSelect: () =>
                            setClearConfirm({
                              agentId: activeBinding.agentId,
                              mode: "force",
                            }),
                        },
                      ]}
                    />
                  </div>
                </div>

                {/* Mini Interlock Topology Strip: Agent → Local Gateway → Active Plan → Upstream Sources */}
                {(() => {
                  const activeSourceToolIds = Array.from(
                    new Set(
                      activeExposedModels
                        .map((m) => splitScopedModelId(m.modelId).toolId)
                        .filter((id): id is string => Boolean(id))
                    )
                  );
                  const linkHealthy =
                    gateway.running &&
                    Boolean(activeAgentPool) &&
                    activeBinding.status !== "drifted" &&
                    activeBinding.status !== "paused_empty_plan";
                  return (
                    <div
                      aria-hidden="true"
                      className="flex items-center gap-2 rounded-xl border border-zinc-200/70 bg-zinc-50/70 px-3 py-2 dark:border-white/[0.06] dark:bg-zinc-950/45"
                    >
                      <div className="flex shrink-0 items-center gap-1.5">
                        <span className="qwt-node qwt-node-sm">
                          <AgentBrandIcon agentId={activeBinding.agentId} size="xs" />
                        </span>
                        <span className="hidden text-label-xs font-medium text-zinc-700 @md:inline dark:text-zinc-300">
                          {getAgentDisplayName(activeBinding.agentId, activeBinding.name)}
                        </span>
                      </div>

                      <svg className="h-3 min-w-6 flex-1" viewBox="0 0 64 12" preserveAspectRatio="none">
                        <line
                          x1="0"
                          y1="6"
                          x2="64"
                          y2="6"
                          strokeWidth="1.5"
                          strokeDasharray="4 4"
                          className={
                            linkHealthy
                              ? "qw-topo-flow stroke-brand-500/80 dark:stroke-brand-400/80"
                              : activeBinding.status === "drifted"
                                ? "stroke-amber-500/80"
                                : "stroke-zinc-300 dark:stroke-zinc-700"
                          }
                        />
                      </svg>

                      <div className="flex shrink-0 items-center gap-1.5">
                        <span
                          className="qwt-node qwt-node-sm"
                          data-tone={
                            activeBinding.status === "drifted"
                              ? "warn"
                              : gateway.running
                                ? "brand"
                                : undefined
                          }
                        >
                          <ShieldCheck className="h-3.5 w-3.5" />
                        </span>
                        <span className="font-mono text-[11px] font-medium tabular-nums text-zinc-700 dark:text-zinc-300">
                          :{gateway.port}
                        </span>
                      </div>

                      <svg className="h-3 min-w-6 flex-1" viewBox="0 0 64 12" preserveAspectRatio="none">
                        <line
                          x1="0"
                          y1="6"
                          x2="64"
                          y2="6"
                          strokeWidth="1.5"
                          strokeDasharray="4 4"
                          className={
                            linkHealthy
                              ? "qw-topo-flow stroke-brand-500/80 dark:stroke-brand-400/80"
                              : "stroke-zinc-300 dark:stroke-zinc-700"
                          }
                        />
                      </svg>

                      <div className="flex min-w-0 shrink-0 items-center gap-1.5">
                        <span
                          className="qwt-node qwt-node-sm"
                          data-tone={activeAgentPool ? "brand" : undefined}
                        >
                          <Layers className="h-3.5 w-3.5" />
                        </span>
                        <span className="max-w-[110px] truncate text-label-xs font-medium text-zinc-700 dark:text-zinc-200">
                          {activeAgentPool ? localizeBackendError(activeAgentPool.name) : t("agents.plan.unboundOption")}
                        </span>
                        {activeSourceToolIds.length > 0 && (
                          <span className="hidden items-center -space-x-1 @lg:inline-flex">
                            {activeSourceToolIds.slice(0, 4).map((tid) => (
                              <span
                                key={tid}
                                className="inline-flex h-4 w-4 items-center justify-center rounded-full bg-white ring-1 ring-zinc-200/80 dark:bg-zinc-900 dark:ring-zinc-700"
                              >
                                <UpstreamMemberIcon toolId={tid} size="xs" className="scale-75" />
                              </span>
                            ))}
                            {activeSourceToolIds.length > 4 && (
                              <span className="inline-flex h-4 min-w-4 items-center justify-center rounded-full bg-zinc-200 px-1 font-mono text-[9px] font-semibold text-zinc-600 dark:bg-zinc-800 dark:text-zinc-300">
                                +{activeSourceToolIds.length - 4}
                              </span>
                            )}
                          </span>
                        )}
                      </div>
                    </div>
                  );
                })()}

                {/* Alert Banners (Empty plan / Drift / Restart / Proxy) */}
                {activeBinding.status === "paused_empty_plan" && (
                  <div className="flex flex-wrap items-center gap-2 rounded-xl border border-sky-500/25 tone-info px-3 py-2 text-xs">
                    <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
                    <span className="flex-1">
                      {t("agents.ui.emptyPlanBanner", {
                        plan: activeAgentPool ? localizeBackendError(activeAgentPool.name) : "",
                      })}
                    </span>
                    {activeAgentPool && (
                      <button
                        type="button"
                        onClick={() => jumpToPlanEditor(activeAgentPool.id, "models")}
                        className="btn btn-xs btn-secondary shrink-0 gap-1"
                      >
                        {t("agents.ui.emptyPlanCta")}
                      </button>
                    )}
                  </div>
                )}

                {activeBinding.status === "drifted" && activeBinding.driftReason && (
                  <div className="flex items-start gap-2 rounded-xl border border-amber-500/25 tone-warn px-3 py-2 text-xs">
                    <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
                    <span className="flex-1">{activeBinding.driftReason}</span>
                  </div>
                )}

                {activeBinding.restartHint && (
                  <div className="flex items-start gap-2 rounded-xl border border-sky-500/25 tone-info px-3 py-2 text-xs">
                    <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
                    <span className="flex-1">{activeBinding.restartHint}</span>
                  </div>
                )}
              </div>

              {/* 2. Card-Based Routing Plan Selector */}
              <section className="surface-card space-y-3 p-4" data-testid="agent-plan-selector">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div>
                    <h3 className="flex items-center gap-1.5 text-sm font-semibold text-zinc-900 dark:text-zinc-100">
                      <Layers className="h-4 w-4 text-brand-500" aria-hidden="true" />
                      {t("agents.workspace.bindPlanSectionTitle")}
                    </h3>
                    <p className="mt-0.5 text-label-xs text-zinc-500 dark:text-zinc-400">
                      {t("agents.workspace.bindPlanSectionDesc")}
                    </p>
                  </div>
                  <button
                    type="button"
                    onClick={() =>
                      openCreatePlanModal(activeAgentPool?.id ?? null, {
                        bindAfterCreate: true,
                      })
                    }
                    className="btn btn-xs btn-secondary gap-1"
                    data-testid="agent-new-plan-btn"
                  >
                    <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                    {t("agents.plan.newBtn")}
                  </button>
                </div>

                <div
                  className="grid gap-2.5 [grid-template-columns:repeat(auto-fit,minmax(min(300px,100%),1fr))]"
                  role="radiogroup"
                  aria-label={t("agents.plan.selectAria", {
                    agent: getAgentDisplayName(activeBinding.agentId, activeBinding.name),
                  })}
                >
                  {pools.map((plan) => {
                    const isSelected = activeAgentPool?.id === plan.id;
                    const isDefault = plan.id === DEFAULT_PLAN_ID;
                    const modelCount = countPoolEnabledModels(plan);
                    const boundAgents = getPlanBoundAgents(plan.id);
                    const otherBoundAgents = boundAgents.filter(
                      (b) => b.agentId !== activeBinding.agentId
                    );
                    const strategyLabel =
                      plan.strategy === "quota_first"
                        ? t("agents.workspace.strategyShortQuota")
                        : t("agents.workspace.strategyShortOrder");

                    return (
                      <div
                        key={plan.id}
                        data-testid={`plan-card-${plan.id}`}
                        className={`flex flex-col justify-between rounded-xl border p-3 transition ${
                          isSelected
                            ? "border-brand-400 bg-brand-50/55 ring-1 ring-brand-400/30 dark:border-brand-500/70 dark:bg-brand-950/35"
                            : "border-zinc-200/80 bg-zinc-50/50 hover:border-zinc-300 dark:border-zinc-800 dark:bg-zinc-900/40 dark:hover:border-zinc-700"
                        }`}
                      >
                        <button
                          type="button"
                          role="radio"
                          aria-checked={isSelected}
                          onClick={() => bindAgentToPlan(activeBinding.agentId, plan.id)}
                          className="w-full text-left"
                        >
                          <div className="flex items-start justify-between gap-2">
                            <div className="flex min-w-0 items-center gap-1.5">
                              <span
                                className={`flex h-4 w-4 shrink-0 items-center justify-center rounded-full border ${
                                  isSelected
                                    ? "border-brand-500 bg-brand-500 text-white"
                                    : "border-zinc-300 dark:border-zinc-600"
                                }`}
                              >
                                {isSelected && <Check className="h-2.5 w-2.5" />}
                              </span>
                              <span className="truncate text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                                {localizeBackendError(plan.name)}
                              </span>
                            </div>
                            {isDefault && (
                              <span className="shrink-0 rounded-full bg-zinc-200/80 px-1.5 py-0.5 text-[10px] font-medium text-zinc-600 dark:bg-zinc-800 dark:text-zinc-300">
                                {t("agents.workspace.builtinBadge")}
                              </span>
                            )}
                          </div>

                          <div className="mt-2 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-label-xs text-zinc-500 dark:text-zinc-400">
                            <span>{t("agents.workspace.modelCountBadge", { count: modelCount })}</span>
                            <span aria-hidden="true">·</span>
                            <span>{strategyLabel}</span>
                          </div>

                          <p className="mt-1 truncate text-[11px] text-zinc-500 dark:text-zinc-400">
                            {otherBoundAgents.length > 0
                              ? t("agents.plan.sharedWith", {
                                  names: otherBoundAgents
                                    .map((b) => getAgentDisplayName(b.agentId, b.name))
                                    .join("、"),
                                })
                              : boundAgents.length > 0
                                ? t("agents.workspace.boundAgentCount", {
                                    count: boundAgents.length,
                                  })
                                : t("agents.workspace.noBoundAgentsShort")}
                          </p>
                        </button>

                        {isSelected && (
                          <div className="mt-2.5 border-t border-brand-200/60 pt-2 dark:border-brand-800/50">
                            <button
                              type="button"
                              onClick={() => jumpToPlanEditor(plan.id, "models")}
                              data-testid={`edit-bound-plan-${plan.id}`}
                              className="inline-flex items-center gap-1 text-xs font-medium text-brand-700 transition hover:text-brand-800 dark:text-brand-300 dark:hover:text-brand-200"
                            >
                              <span>{t("agents.workspace.editThisPlan")}</span>
                              <ArrowRight className="h-3.5 w-3.5" aria-hidden="true" />
                            </button>
                          </div>
                        )}
                      </div>
                    );
                  })}

                  {/* Unbound Option Card */}
                  <button
                    type="button"
                    role="radio"
                    aria-checked={activeAgentPool === null}
                    onClick={() => bindAgentToPlan(activeBinding.agentId, null)}
                    data-testid="plan-card-unbound"
                    className={`flex flex-col justify-between rounded-xl border p-3 text-left transition ${
                      activeAgentPool === null
                        ? "border-zinc-400 bg-zinc-100/80 ring-1 ring-zinc-400/30 dark:border-zinc-600 dark:bg-zinc-800/70"
                        : "border-dashed border-zinc-300/80 bg-transparent hover:border-zinc-400 dark:border-zinc-700 dark:hover:border-zinc-600"
                    }`}
                  >
                    <div className="flex items-center gap-1.5">
                      <Unlink className="h-3.5 w-3.5 text-zinc-500" aria-hidden="true" />
                      <span className="text-xs font-semibold text-zinc-800 dark:text-zinc-200">
                        {t("agents.plan.unboundOption")}
                      </span>
                    </div>
                    <p className="mt-2 text-[11px] text-zinc-500 dark:text-zinc-400">
                      {t("agents.workspace.unboundCardDesc")}
                    </p>
                  </button>
                </div>
              </section>

              {/* 3. Read-Only Effective Models & Per-Agent Startup Default Model */}
              <section className="surface-card space-y-3 p-4" data-testid="agent-effective-models">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div>
                    <h3 className="text-sm font-semibold text-zinc-900 dark:text-zinc-100">
                      {t("agents.workspace.effectiveModelsTitle")} ({activeExposedModels.length})
                    </h3>
                    <p className="mt-0.5 text-label-xs text-zinc-500 dark:text-zinc-400">
                      {t("agents.workspace.effectiveModelsDesc")}
                    </p>
                  </div>
                  {activeAgentPool && (
                    <button
                      type="button"
                      onClick={() => jumpToPlanEditor(activeAgentPool.id, "models")}
                      className="btn btn-xs btn-ghost gap-1 text-brand-600 dark:text-brand-400"
                    >
                      <span>{t("agents.workspace.editPlanModelsLink")}</span>
                      <ArrowRight className="h-3 w-3" aria-hidden="true" />
                    </button>
                  )}
                </div>

                {activeAgentPool === null ? (
                  <div className="qwt-dot-grid flex flex-col items-center justify-center gap-2 rounded-xl border border-dashed border-zinc-200/90 bg-zinc-50/40 px-4 py-7 text-center dark:border-zinc-800 dark:bg-zinc-900/25">
                    <span className="flex h-8 w-8 items-center justify-center rounded-lg bg-zinc-100 text-zinc-500 dark:bg-zinc-800 dark:text-zinc-400">
                      <Unlink className="h-4 w-4" aria-hidden="true" />
                    </span>
                    <p className="max-w-sm text-xs text-zinc-500 dark:text-zinc-400">
                      {t("agents.workspace.unboundModelsPrompt")}
                    </p>
                  </div>
                ) : activeExposedModels.length === 0 ? (
                  <div className="qwt-dot-grid flex flex-col items-center justify-center gap-2.5 rounded-xl border border-dashed border-zinc-200/90 bg-zinc-50/40 px-4 py-7 text-center dark:border-zinc-800 dark:bg-zinc-900/25">
                    <span className="flex h-8 w-8 items-center justify-center rounded-lg bg-brand-500/12 text-brand-700 dark:bg-brand-500/20 dark:text-brand-300">
                      <Layers className="h-4 w-4" aria-hidden="true" />
                    </span>
                    <p className="max-w-sm text-xs text-zinc-500 dark:text-zinc-400">
                      {t("agents.workspace.emptyPlanModelsPrompt", {
                        plan: localizeBackendError(activeAgentPool.name),
                      })}
                    </p>
                    <button
                      type="button"
                      onClick={() => jumpToPlanEditor(activeAgentPool.id, "models")}
                      data-testid="goto-plan-pick-models-btn"
                      className="btn btn-xs btn-primary gap-1"
                    >
                      <span>{t("agents.workspace.gotoPickModelsCta")}</span>
                      <ArrowRight className="h-3 w-3" aria-hidden="true" />
                    </button>
                  </div>
                ) : modelVendorGroups.length === 0 ? (
                  <div className="grid gap-2 [grid-template-columns:repeat(auto-fit,minmax(min(300px,100%),1fr))]">
                    {activeExposedModels.map(renderEffectiveModelCard)}
                  </div>
                ) : (
                  <div className="space-y-3" data-testid="effective-model-vendor-groups">
                    {modelVendorGroups.map((group) => {
                      const groupKey = group.toolId ?? "__unknown";
                      const collapsed = collapsedVendorGroups.has(groupKey);
                      const vendorName = group.toolId
                        ? getExposedVendorName(group.toolId)
                        : t("agents.workspace.unlabeledVendor");
                      return (
                        <div
                          key={groupKey}
                          className="space-y-2"
                          data-testid={`effective-model-group-${groupKey}`}
                        >
                          <button
                            type="button"
                            onClick={() => toggleVendorGroup(groupKey)}
                            aria-expanded={!collapsed}
                            className="flex w-full items-center gap-1.5 text-left"
                          >
                            <ChevronDown
                              className={`h-3 w-3 shrink-0 text-zinc-400 transition-transform ${
                                collapsed ? "-rotate-90" : ""
                              }`}
                              aria-hidden="true"
                            />
                            <UpstreamMemberIcon toolId={group.toolId ?? "custom"} size="xs" />
                            <span className="truncate text-label-xs font-semibold text-zinc-700 dark:text-zinc-200">
                              {vendorName}
                            </span>
                            <span className="badge badge-neutral shrink-0 text-[10px]">
                              {t("agents.workspace.modelCountBadge", {
                                count: group.items.length,
                              })}
                            </span>
                          </button>
                          {!collapsed && (
                            <div className="grid gap-2 pl-4 [grid-template-columns:repeat(auto-fill,minmax(min(300px,100%),1fr))]">
                              {group.items.map(renderEffectiveModelCard)}
                            </div>
                          )}
                        </div>
                      );
                    })}
                  </div>
                )}
              </section>

              {/* 4. Compatibility Options (Only rendered for agents with specific compat options) */}
              {AGENTS_WITH_COMPAT_OPTIONS.has(activeBinding.agentId) && (
              <section className="surface-card space-y-2.5 p-3.5">
                <h3 className="text-sm font-semibold text-zinc-900 dark:text-zinc-100">
                  {getAgentDisplayName(activeBinding.agentId, activeBinding.name)}{" "}
                  {t("agents.ui.compatOptions")}
                </h3>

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
                    <span className="flex items-center gap-1.5">
                      <ShieldCheck className="h-3.5 w-3.5 text-emerald-500" aria-hidden="true" />
                      {t("agents.ui.written")} <code>qwitch_models.json</code>
                      {t("agents.ui.codexPreserve")}
                    </span>
                  )}

                  {activeBinding.agentId === "dsh" && (
                    <span>
                      {t("agents.ui.dualCredentialCheck")}
                      <code>.env</code> {t("agents.ui.writtenDot")}{" "}
                      <code>.credentials.yaml</code>{" "}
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
                        {t("agents.ui.opencodeConfigFormatPrefix")}{" "}
                        <code>opencode.jsonc</code>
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
                    <span className="flex items-center gap-1.5">
                      <ShieldCheck className="h-3.5 w-3.5 text-emerald-500" aria-hidden="true" />
                      {t("agents.ui.written")} <code>mimocode.jsonc</code>
                      {t("agents.ui.managedNodesOnly")} <code>provider.qwitch</code>
                      {t("agents.ui.restartDesktopToApply")}
                    </span>
                  )}

                  {activeBinding.agentId === "zcode" && (
                    <span className="flex items-center gap-1.5">
                      <ShieldCheck className="h-3.5 w-3.5 text-emerald-500" aria-hidden="true" />
                      {t("agents.ui.written")} <code>config.json</code>
                      {t("agents.ui.managedNodesOnly")} <code>provider.qwitch</code>
                      {t("agents.ui.restartDesktopToApply")}
                    </span>
                  )}

                  {activeBinding.agentId === "hermes" && (
                    <span className="flex flex-wrap items-center gap-x-1.5 gap-y-1">
                      <ShieldCheck className="h-3.5 w-3.5 text-emerald-500" aria-hidden="true" />
                      {t("agents.ui.written")} <code>~/.hermes/config.yaml</code>
                      {t("agents.ui.managedNodesOnly")} <code>providers.qwitch</code>
                      {t("agents.ui.restartDesktopToApply")}
                      <span className="basis-full text-label-xs text-zinc-500 dark:text-zinc-400">
                        {t("agents.ui.hermesProfilesHint")}
                      </span>
                    </span>
                  )}
                </div>
              </section>
              )}

              {/* Generic Standard Endpoint Card (Collapsible Terminal Drawer) */}
              <section className="surface-card overflow-hidden p-4">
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
                      className="field-input max-w-full min-w-0 font-mono text-xs"
                    >
                      {customExportModels.map((m) => (
                        <option key={m.wireId} value={m.wireId} title={m.wireId}>
                          {m.label}
                        </option>
                      ))}
                    </select>
                    <button
                      type="button"
                      onClick={() => copyText("customEnv", customEndpointContent)}
                      className="btn btn-xs btn-secondary gap-1.5"
                    >
                      {copiedId === "customEnv" ? (
                        <CheckCircle2 className="qwt-check-pop h-3.5 w-3.5 text-emerald-500" />
                      ) : (
                        <Terminal className="h-3.5 w-3.5" />
                      )}
                      {copiedId === "customEnv"
                        ? t("agents.ui.envCopied")
                        : t("agents.ui.copyEnv")}
                    </button>
                    <button
                      type="button"
                      aria-expanded={customEndpointExpanded}
                      onClick={() => setCustomEndpointExpanded((prev) => !prev)}
                      className="btn btn-xs btn-ghost px-1.5 text-zinc-500"
                    >
                      <ChevronDown
                        className={`h-3.5 w-3.5 transition-transform duration-150 ${
                          customEndpointExpanded ? "rotate-180" : ""
                        }`}
                        aria-hidden="true"
                      />
                    </button>
                  </div>
                </div>

                {customEndpointExpanded && (
                  <div className="mt-3 overflow-hidden rounded-xl border border-zinc-200/80 bg-zinc-950/[0.025] dark:border-white/[0.08] dark:bg-zinc-950/75">
                    <div className="flex flex-wrap items-center justify-between gap-2 border-b border-zinc-200/70 bg-zinc-100/70 px-3 py-1.5 dark:border-white/[0.06] dark:bg-white/[0.03]">
                      <div className="flex flex-wrap gap-1.5">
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
                      <span className="font-mono text-[10px] text-zinc-400 dark:text-zinc-500">
                        http://{gateway.host}:{gateway.port}/v1
                      </span>
                    </div>
                    <pre className="overflow-x-auto p-3 font-mono text-label-xs leading-relaxed text-zinc-700 dark:text-zinc-300">
                      {customEndpointContent}
                    </pre>
                  </div>
                )}
              </section>
              </div>
            </section>
          )}
        </div>
      ) : (
        /* Workspace 2: 调度方案（独立 chunk，按需加载） */
        <Suspense fallback={null}>
          <RoutingPlansWorkspace
            selectedPlanId={selectedPlanId}
            onSelectPlanId={setSelectedPlanId}
            activeTab={planTab}
            onChangeTab={setPlanTab}
            visibleToolIds={visibleToolIds}
            libraryLoading={libraryLoading}
            onOpenCreatePlan={(sourcePoolId) =>
              openCreatePlanModal(sourcePoolId, { bindAfterCreate: false })
            }
            onOpenRenamePlan={(pool) =>
              setPlanRenameModal({ poolId: pool.id, name: localizeBackendError(pool.name) })
            }
            onOpenDeletePlan={(pool) => setPlanDeleteModal(pool)}
            onJumpToAgent={jumpToAgentDetail}
            onNavigate={onNavigate}
          />
        </Suspense>
      )}

      {/* Shared Modals */}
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

      {/* Create Plan Dialog */}
      <ConfirmDialog
        open={planCreateModal.open}
        title={t("agents.plan.createTitle")}
        description={t("agents.plan.createDesc")}
        confirmLabel={t("agents.plan.createConfirm")}
        confirmDisabled={!planCreateModal.name.trim()}
        initialFocusRef={createPlanInputRef}
        extra={
          <div className="space-y-3 text-xs">
            <label className="block space-y-1">
              <span className="font-medium text-zinc-700 dark:text-zinc-300">
                {t("agents.plan.nameLabel")}
              </span>
              <input
                ref={createPlanInputRef}
                type="text"
                autoFocus
                value={planCreateModal.name}
                onChange={(e) =>
                  setPlanCreateModal((prev) => ({ ...prev, name: e.target.value }))
                }
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    submitCreatePlan();
                  }
                }}
                placeholder={t("agents.plan.namePlaceholder")}
                className="field-input w-full"
              />
            </label>
            {pools.length > 0 && (
              <div className="space-y-1.5">
                <span className="font-medium text-zinc-700 dark:text-zinc-300">
                  {t("agents.plan.modeLabel")}
                </span>
                <div className="space-y-1">
                  <label className="flex cursor-pointer items-center gap-2 rounded-lg border border-zinc-200 px-2.5 py-1.5 dark:border-zinc-800">
                    <input
                      type="radio"
                      name="plan-create-mode"
                      checked={planCreateModal.mode === "blank"}
                      onChange={() =>
                        setPlanCreateModal((prev) => ({
                          ...prev,
                          mode: "blank",
                          sourcePoolId: null,
                        }))
                      }
                    />
                    <span>{t("agents.plan.modeBlank")}</span>
                  </label>
                  <label className="flex cursor-pointer items-center gap-2 rounded-lg border border-zinc-200 px-2.5 py-1.5 dark:border-zinc-800">
                    <input
                      type="radio"
                      name="plan-create-mode"
                      checked={planCreateModal.mode === "clone"}
                      onChange={() =>
                        setPlanCreateModal((prev) => ({
                          ...prev,
                          mode: "clone",
                          sourcePoolId:
                            prev.sourcePoolId ?? activeAgentPool?.id ?? pools[0]?.id ?? null,
                        }))
                      }
                    />
                    <span>
                      {t("agents.plan.modeClone", {
                        name: localizeBackendError(
                          pools.find((p) => p.id === planCreateModal.sourcePoolId)?.name ??
                            activeAgentPool?.name ??
                            pools[0]?.name ??
                            ""
                        ),
                      })}
                    </span>
                  </label>
                </div>
              </div>
            )}
            {workspaceMode === "agents" && activeBinding && (
              <label className="flex cursor-pointer items-center gap-2 text-zinc-700 dark:text-zinc-300">
                <input
                  type="checkbox"
                  checked={planCreateModal.bindAfterCreate}
                  onChange={(e) =>
                    setPlanCreateModal((prev) => ({
                      ...prev,
                      bindAfterCreate: e.target.checked,
                    }))
                  }
                />
                <span>
                  {t("agents.plan.bindAfterCreate", {
                    agent: getAgentDisplayName(activeBinding.agentId, activeBinding.name),
                  })}
                </span>
              </label>
            )}
          </div>
        }
        onCancel={() => setPlanCreateModal((prev) => ({ ...prev, open: false }))}
        onConfirm={submitCreatePlan}
      />

      {/* Rename Plan Dialog */}
      <ConfirmDialog
        open={planRenameModal !== null}
        title={t("agents.plan.renameTitle")}
        description={t("agents.plan.createDesc")}
        confirmLabel={t("agents.plan.renameConfirm")}
        confirmDisabled={!planRenameModal?.name.trim()}
        initialFocusRef={renamePlanInputRef}
        extra={
          <label className="block space-y-1 text-xs">
            <span className="font-medium text-zinc-700 dark:text-zinc-300">
              {t("agents.plan.nameLabel")}
            </span>
            <input
              ref={renamePlanInputRef}
              type="text"
              autoFocus
              value={planRenameModal?.name ?? ""}
              onChange={(e) =>
                setPlanRenameModal((prev) =>
                  prev ? { ...prev, name: e.target.value } : null
                )
              }
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  submitRenamePlan();
                }
              }}
              placeholder={t("agents.plan.namePlaceholder")}
              className="field-input w-full"
            />
          </label>
        }
        onCancel={() => setPlanRenameModal(null)}
        onConfirm={submitRenamePlan}
      />

      {/* Delete Plan Dialog */}
      <ConfirmDialog
        open={planDeleteModal !== null}
        danger
        title={t("agents.plan.deleteTitle", {
          name: planDeleteModal ? localizeBackendError(planDeleteModal.name) : "",
        })}
        description={
          planDeleteModal && getPlanBoundAgents(planDeleteModal.id).length > 0
            ? t("agents.plan.deleteDesc", {
                count: getPlanBoundAgents(planDeleteModal.id).length,
              })
            : t("agents.plan.deleteDescNone")
        }
        confirmLabel={t("agents.plan.deleteConfirm")}
        onCancel={() => setPlanDeleteModal(null)}
        onConfirm={() => {
          if (!planDeleteModal) return;
          const id = planDeleteModal.id;
          setPlanDeleteModal(null);
          deletePool(id);
        }}
      />
    </div>
  );
}
