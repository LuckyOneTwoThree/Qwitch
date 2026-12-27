import { useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowDown,
  ArrowDownWideNarrow,
  ArrowRight,
  ArrowUp,
  Check,
  ChevronDown,
  ChevronUp,
  Copy,
  Crown,
  Flame,
  Info,
  KeyRound,
  Layers,
  Loader2,
  Pencil,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  ShieldCheck,
  Sparkles,
  Trash2,
  X,
} from "lucide-react";
import type { NavSection } from "./types";
import {
  DEFAULT_PLAN_ID,
  useCooldownBoundaryMs,
  useCooldownNowMs,
  usePoolActions,
  usePoolBindings,
  usePoolGetters,
  usePoolModelRefresh,
  usePoolPools,
} from "../../context/usePoolPrototypeStore";
import {
  countPoolEnabledModels,
  formatScopedModelId,
  splitScopedModelId,
} from "../../domain/poolDomain";
import type { AccountPool, AgentBinding, PoolStrategy, TargetAgentId } from "../../types/pool";
import { AgentBrandIcon, UpstreamMemberIcon } from "../../components/AgentBrandIcon";
import {
  getAgentDisplayName,
  getToolBrandMeta,
  isApiProviderTool,
} from "../../domain/toolRegistry";
import { ConfirmDialog } from "../../components/ui/ConfirmDialog";
import { SegmentedControl } from "../../components/ui/SegmentedControl";
import { Tooltip } from "../../components/ui/Tooltip";
import {
  gatewayUnsupportedReason,
  isToolGatewayRoutable,
} from "../../domain/toolScope";
import {
  formatModelSpec,
  formatModelSpecTitle,
  splitModelTierId,
} from "../../domain/modelMeta";
import { useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import { accountDisplayLabel } from "../../domain/accountLabel";
import { localizedQuotaText } from "../../domain/quotaText";

type ModelLike = { id: string; isFree?: boolean; creditMultiplier?: number };
type ModelQuickFilter = "all" | "checked" | "low_rate" | "flagship";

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

function AccountCooldownBadge({ cooldownUntilMs }: { cooldownUntilMs?: number | null }) {
  const { t } = useI18n();
  const nowMs = useCooldownNowMs();
  const remainSec =
    typeof cooldownUntilMs === "number" && cooldownUntilMs > nowMs
      ? Math.ceil((cooldownUntilMs - nowMs) / 1000)
      : 0;
  if (remainSec <= 0) return null;
  return (
    <span
      className="badge badge-danger gap-0.5 font-mono tabular-nums"
      title={t("agents.ui.cooldownBadgeTooltip", { sec: remainSec })}
    >
      <Flame className="h-2.5 w-2.5" aria-hidden="true" />
      {t("agents.ui.cooldownBadge", { sec: remainSec })}
    </span>
  );
}

function getPoolActiveToolIds(pool: AccountPool): string[] {
  const enabledPolicies = new Set(
    pool.modelPolicies.filter((mp) => mp.enabled).map((mp) => mp.modelId)
  );
  const tools = new Set<string>();
  for (const m of pool.members) {
    if (!m.enabled) continue;
    for (const rawMid of m.supportedModels) {
      const { toolId, modelId } = splitScopedModelId(rawMid);
      const tid = toolId || m.toolId;
      const scoped = formatScopedModelId(tid, modelId);
      if (
        enabledPolicies.has(rawMid) ||
        enabledPolicies.has(scoped) ||
        (!toolId && enabledPolicies.has(modelId))
      ) {
        tools.add(tid);
        break;
      }
    }
  }
  return Array.from(tools);
}

/** 紧凑堆叠的关联 Agent 小图标组：超出 maxVisible 时以 +N 省略标收口，悬停可看完整名称 */
function AgentAvatarStack({
  agents,
  maxVisible = 4,
  ringClassName = "ring-white dark:ring-zinc-900",
  testId,
}: {
  agents: readonly AgentBinding[];
  maxVisible?: number;
  ringClassName?: string;
  testId?: string;
}) {
  if (agents.length === 0) return null;
  const visible = agents.slice(0, maxVisible);
  const overflow = agents.slice(maxVisible);
  const overflowTitle = overflow
    .map((a) => getAgentDisplayName(a.agentId, a.name))
    .join("、");

  return (
    <div
      data-testid={testId}
      className="inline-flex shrink-0 items-center -space-x-1.5"
      aria-label={agents.map((a) => getAgentDisplayName(a.agentId, a.name)).join(", ")}
    >
      {visible.map((agent) => {
        const displayName = getAgentDisplayName(agent.agentId, agent.name);
        return (
          <span
            key={agent.agentId}
            title={displayName}
            className={`inline-flex h-5 w-5 items-center justify-center rounded-full bg-white shadow-2xs ring-2 dark:bg-zinc-900 ${ringClassName}`}
          >
            <AgentBrandIcon agentId={agent.agentId} size="xs" />
          </span>
        );
      })}
      {overflow.length > 0 && (
        <span
          title={overflowTitle}
          className={`inline-flex h-5 min-w-5 items-center justify-center rounded-full bg-zinc-100 px-1 text-[10px] font-semibold leading-none text-zinc-600 ring-2 dark:bg-zinc-800 dark:text-zinc-300 ${ringClassName}`}
        >
          +{overflow.length}
        </span>
      )}
    </div>
  );
}

type AccountRatioTone = "normal" | "partial" | "disabled" | "empty";

const AGENT_BACKEND_NOTICE_KEY = "qwitch.doubaowork.agentBackendNoticeCollapsed";

/**
 * 豆包工作不是模型接口而是端到端自主 Agent，必须在这里说清楚。
 *
 * 它没有面向第三方的模型接口：整段对话被压成一条消息交给豆包自己的云端 Agent，
 * 由它自行规划并用自己的工具执行；工具调用语义、执行环境、可复现性都与普通订阅
 * 模型不同。不提示的话，用户会默认它和「主号优先切备」的订阅工具一样可精确控制，
 * 而这正是接入后「工具行为失控 / 文件被改」的来源。
 *
 * 提示只在选中豆包工作时出现，可折叠，折叠状态记在本地，不打扰已经了解过的用户。
 */
export function AgentBackendNotice() {
  const { t } = useI18n();
  const [collapsed, setCollapsed] = useState(() => {
    try {
      return window.localStorage.getItem(AGENT_BACKEND_NOTICE_KEY) === "1";
    } catch {
      return false;
    }
  });

  const persist = (next: boolean) => {
    setCollapsed(next);
    try {
      window.localStorage.setItem(AGENT_BACKEND_NOTICE_KEY, next ? "1" : "0");
    } catch {
      // localStorage 不可用（隐私模式 / 配额满）时只影响记忆，不阻断提示
    }
  };

  if (collapsed) {
    return (
      <button
        type="button"
        onClick={() => persist(false)}
        data-testid="agent-backend-notice-expand"
        className="flex w-full items-center gap-1.5 rounded-xl border border-amber-200/70 bg-amber-50/60 px-3 py-1.5 text-left text-[11px] text-amber-800 transition hover:bg-amber-50 dark:border-amber-900/60 dark:bg-amber-950/35 dark:text-amber-200 dark:hover:bg-amber-950/55"
      >
        <Info className="h-3 w-3 shrink-0" aria-hidden="true" />
        <span className="truncate font-medium">{t("agents.ui.agentBackendBadge")}</span>
        <span aria-hidden="true">·</span>
        <span className="truncate opacity-80">{t("agents.ui.agentBackendBannerTitle")}</span>
        <ChevronDown className="ml-auto h-3 w-3 shrink-0" aria-hidden="true" />
      </button>
    );
  }

  return (
    <section
      data-testid="agent-backend-notice"
      className="rounded-xl border border-amber-200/80 bg-amber-50/70 p-3 dark:border-amber-900/60 dark:bg-amber-950/40"
    >
      <div className="flex items-start gap-2">
        <Info
          className="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400"
          aria-hidden="true"
        />
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="badge badge-warn shrink-0 text-[10px]">
              {t("agents.ui.agentBackendBadge")}
            </span>
            <h4 className="text-xs font-semibold text-amber-900 dark:text-amber-100">
              {t("agents.ui.agentBackendBannerTitle")}
            </h4>
          </div>
          <p className="mt-1 text-[11px] leading-relaxed text-amber-800/90 dark:text-amber-200/85">
            {t("agents.ui.agentBackendBannerDesc")}
          </p>
        </div>
        <button
          type="button"
          onClick={() => persist(true)}
          aria-label={t("agents.ui.agentBackendBannerCollapse")}
          title={t("agents.ui.agentBackendBannerCollapse")}
          data-testid="agent-backend-notice-collapse"
          className="shrink-0 rounded-md p-0.5 text-amber-700/70 transition hover:bg-amber-100/60 hover:text-amber-900 dark:text-amber-300/70 dark:hover:bg-amber-900/40 dark:hover:text-amber-100"
        >
          <X className="h-3 w-3" aria-hidden="true" />
        </button>
      </div>
    </section>
  );
}

interface SourceSwitcherItem {
  id: string;
  name: string;
  badgeText: string;
  tooltipSubtitle: string;
  highlighted: boolean;
  isApi: boolean;
  ratioTone?: AccountRatioTone;
  hasCooldown?: boolean;
  activeInPlan?: boolean;
}

/** 方案编辑区顶部紧凑来源切换栏：模型页用稀疏品牌色角标表达已选数量，账号页用内联比例胶囊与方案活跃态联动消除视觉歧义 */
function PlanSourceIconBar({
  mode,
  items,
  activeId,
  onSelect,
  summaryText,
}: {
  mode: "models" | "accounts";
  items: readonly SourceSwitcherItem[];
  activeId: string;
  onSelect: (id: string) => void;
  summaryText?: string;
}) {
  const subItems = useMemo(() => items.filter((i) => !i.isApi), [items]);
  const apiItems = useMemo(() => items.filter((i) => i.isApi), [items]);
  const hasBothGroups = subItems.length > 0 && apiItems.length > 0;

  const renderSourceButton = (item: SourceSwitcherItem) => {
    const selected = item.id === activeId;
    const dimmed = mode === "accounts" && !selected && item.activeInPlan === false;
    const baseButtonClass = selected
      ? "border-brand-400/80 bg-brand-50/90 shadow-2xs dark:border-brand-500/60 dark:bg-brand-950/50"
      : "border-transparent bg-zinc-100/60 hover:border-zinc-200/90 hover:bg-white dark:bg-zinc-800/50 dark:hover:border-zinc-700/80 dark:hover:bg-zinc-800";

    if (mode === "accounts") {
      const ratioToneClass =
        item.ratioTone === "partial"
          ? "text-amber-600 dark:text-amber-400"
          : item.ratioTone === "disabled"
            ? "text-rose-500 dark:text-rose-400"
            : item.ratioTone === "empty"
              ? "text-zinc-400 dark:text-zinc-500"
              : selected
                ? "text-brand-700 dark:text-brand-300"
                : "text-zinc-500 dark:text-zinc-400";

      return (
        <Tooltip
          key={item.id}
          side="bottom"
          content={item.name}
          subtitle={item.tooltipSubtitle}
        >
          <button
            type="button"
            aria-label={`${item.name} ${item.badgeText}`}
            aria-pressed={selected}
            onClick={() => onSelect(item.id)}
            className={`relative flex h-8 shrink-0 items-center gap-1.5 rounded-lg border px-2 transition ${baseButtonClass} ${dimmed ? "opacity-60 hover:opacity-100" : ""}`}
          >
            <UpstreamMemberIcon toolId={item.id} size="xs" />
            <span
              className={`font-mono text-[10px] font-medium leading-none tabular-nums ${ratioToneClass}`}
            >
              {item.badgeText}
            </span>
            {item.hasCooldown ? (
              <span
                aria-hidden="true"
                className="absolute -right-0.5 -top-0.5 h-1.5 w-1.5 rounded-full bg-rose-500 ring-2 ring-white dark:ring-zinc-900"
              />
            ) : item.activeInPlan ? (
              <span
                aria-hidden="true"
                className="absolute -right-0.5 -top-0.5 h-1.5 w-1.5 rounded-full bg-brand-500 ring-2 ring-white dark:ring-zinc-900"
              />
            ) : null}
            {selected && (
              <span
                aria-hidden="true"
                className="absolute -bottom-1 left-1/2 h-0.5 w-4 -translate-x-1/2 rounded-full bg-brand-500"
              />
            )}
          </button>
        </Tooltip>
      );
    }

    return (
      <Tooltip
        key={item.id}
        side="bottom"
        content={item.name}
        subtitle={item.tooltipSubtitle}
      >
        <button
          type="button"
          aria-label={item.name}
          aria-pressed={selected}
          onClick={() => onSelect(item.id)}
          className={`relative flex h-8 w-8 shrink-0 items-center justify-center rounded-lg border transition ${baseButtonClass}`}
        >
          <UpstreamMemberIcon toolId={item.id} size="xs" />
          {item.highlighted && (
            <span className="absolute -right-1 -top-1 flex h-3.5 min-w-3.5 items-center justify-center rounded-full bg-brand-600 px-1 text-[9px] font-semibold leading-none text-white ring-2 ring-white dark:bg-brand-500 dark:ring-zinc-900">
              {item.badgeText}
            </span>
          )}
          {selected && (
            <span
              aria-hidden="true"
              className="absolute -bottom-1 left-1/2 h-0.5 w-3.5 -translate-x-1/2 rounded-full bg-brand-500"
            />
          )}
        </button>
      </Tooltip>
    );
  };

  return (
    <nav
      data-testid="plan-source-switcher"
      aria-label="Upstream sources"
      className="shrink-0 border-b border-zinc-200/70 bg-white/80 px-3.5 py-2 dark:border-white/[0.06] dark:bg-[var(--surface-card)]/75"
    >
      <div className="flex w-full flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-1.5">
          {subItems.map(renderSourceButton)}
          {hasBothGroups && (
            <span
              aria-hidden="true"
              className="mx-1 inline-flex items-center gap-1.5"
            >
              <span className="h-4 w-px bg-zinc-200/90 dark:bg-zinc-700/80" />
              <span className="font-mono text-[9px] font-semibold tracking-wider text-zinc-400 uppercase dark:text-zinc-500">
                API
              </span>
            </span>
          )}
          {apiItems.map(renderSourceButton)}
        </div>
        {summaryText && (
          <span className="hidden shrink-0 rounded-full border border-zinc-200/70 bg-zinc-50/90 px-2 py-0.5 font-mono text-[10px] font-medium tabular-nums text-zinc-500 @md:inline-flex dark:border-white/[0.07] dark:bg-zinc-900/60 dark:text-zinc-400">
            {summaryText}
          </span>
        )}
      </div>
    </nav>
  );
}

export interface RoutingPlansWorkspaceProps {
  selectedPlanId: string;
  onSelectPlanId: (poolId: string) => void;
  activeTab: "models" | "accounts";
  onChangeTab: (tab: "models" | "accounts") => void;
  visibleToolIds: string[];
  libraryLoading: boolean;
  onOpenCreatePlan: (sourcePoolId?: string | null) => void;
  onOpenRenamePlan: (pool: AccountPool) => void;
  onOpenDeletePlan: (pool: AccountPool) => void;
  onJumpToAgent: (agentId: TargetAgentId) => void;
  onNavigate?: (section: NavSection) => void;
}

export function RoutingPlansWorkspace({
  selectedPlanId,
  onSelectPlanId,
  activeTab,
  onChangeTab,
  visibleToolIds,
  libraryLoading,
  onOpenCreatePlan,
  onOpenRenamePlan,
  onOpenDeletePlan,
  onJumpToAgent,
  onNavigate,
}: RoutingPlansWorkspaceProps) {
  const { t } = useI18n();
  const nowMs = useCooldownBoundaryMs();
  const { pools } = usePoolPools();
  const { agentBindings } = usePoolBindings();
  const { isRefreshingModels } = usePoolModelRefresh();
  const {
    refreshUpstreamModels,
    ensureUpstreamModels,
    applyToolPresetModels,
    bindAgentToPlan,
    setPlanToolModels,
    selectAllPlanToolModels,
    selectLowRatePlanToolModels,
    invertPlanToolModels,
    clearPlanToolModels,
    clearPlanConfig,
    promotePlanToolPrimaryAccount,
    reorderPlanToolAccount,
    togglePlanToolAccountEnabled,
    setAllPlanToolAccountsEnabled,
    sortPlanToolAccountsByQuota,
    updatePlanToolRoutingOptions,
  } = usePoolActions();
  const {
    getPlanBoundAgents,
    getAgentToolModelOptions,
    getPlanToolEnabledModelIds,
    getPlanToolAccounts,
  } = usePoolGetters();

  const activePlan = useMemo(
    () =>
      pools.find((p) => p.id === selectedPlanId) ??
      pools.find((p) => p.id === DEFAULT_PLAN_ID) ??
      pools[0] ??
      null,
    [pools, selectedPlanId]
  );

  const defaultToolId = useMemo(() => {
    if (visibleToolIds.length === 0) return "";
    return (
      visibleToolIds.find((tid) => getAgentToolModelOptions(tid).length > 0) ??
      visibleToolIds[0]
    );
  }, [getAgentToolModelOptions, visibleToolIds]);

  const editorScrollRef = useRef<HTMLDivElement>(null);
  const [activeToolId, setActiveToolId] = useState<string>(() => defaultToolId);
  const [modelSearch, setModelSearch] = useState("");
  const [modelFilter, setModelFilter] = useState<ModelQuickFilter>("all");
  const [applyingPreset, setApplyingPreset] = useState(false);
  const [linkedAgentsExpanded, setLinkedAgentsExpanded] = useState(false);
  const [clearConfirmScope, setClearConfirmScope] = useState<"models" | "all" | null>(null);

  useEffect(() => {
    setLinkedAgentsExpanded(false);
    setClearConfirmScope(null);
  }, [selectedPlanId]);

  useEffect(() => {
    if (editorScrollRef.current) {
      editorScrollRef.current.scrollTop = 0;
    }
  }, [selectedPlanId, activeTab]);

  useEffect(() => {
    if (visibleToolIds.length === 0) {
      if (activeToolId !== "") setActiveToolId("");
      return;
    }
    if (!activeToolId || !visibleToolIds.includes(activeToolId)) {
      setActiveToolId(defaultToolId);
    }
  }, [activeToolId, defaultToolId, visibleToolIds]);

  useEffect(() => {
    if (!activeToolId) return;
    if (!isToolGatewayRoutable(activeToolId)) return;
    void ensureUpstreamModels({ toolId: activeToolId });
  }, [activeToolId, ensureUpstreamModels]);

  const boundAgents = useMemo(
    () => (activePlan ? getPlanBoundAgents(activePlan.id) : []),
    [activePlan, getPlanBoundAgents]
  );

  const boundAgentIdSet = useMemo(
    () => new Set(boundAgents.map((b) => b.agentId)),
    [boundAgents]
  );

  const sortedAgentsForLinkage = useMemo(() => {
    return [...agentBindings].sort((a, b) => {
      const aBound = boundAgentIdSet.has(a.agentId) ? 0 : 1;
      const bBound = boundAgentIdSet.has(b.agentId) ? 0 : 1;
      if (aBound !== bBound) return aBound - bBound;
      if (a.installed !== b.installed) return a.installed ? -1 : 1;
      return a.name.localeCompare(b.name);
    });
  }, [agentBindings, boundAgentIdSet]);

  const activePlanTotalModels = useMemo(
    () => (activePlan ? countPoolEnabledModels(activePlan) : 0),
    [activePlan]
  );

  const activeToolOptions = useMemo(
    () => (activeToolId ? getAgentToolModelOptions(activeToolId) : []),
    [activeToolId, getAgentToolModelOptions]
  );

  const activeToolEnabledModelIds = useMemo(
    () =>
      activePlan && activeToolId
        ? getPlanToolEnabledModelIds(activePlan.id, activeToolId)
        : [],
    [activePlan, activeToolId, getPlanToolEnabledModelIds]
  );

  const activeToolEnabledSet = useMemo(
    () => new Set(activeToolEnabledModelIds),
    [activeToolEnabledModelIds]
  );

  const activeToolAccounts = useMemo(
    () =>
      activePlan && activeToolId
        ? getPlanToolAccounts(activePlan.id, activeToolId)
        : [],
    [activePlan, activeToolId, getPlanToolAccounts]
  );

  const totalAccountCounts = useMemo(() => {
    if (!activePlan) return { enabled: 0, total: 0 };
    let enabled = 0;
    let total = 0;
    for (const tid of visibleToolIds) {
      const accs = getPlanToolAccounts(activePlan.id, tid);
      total += accs.length;
      enabled += accs.filter((a) => a.enabled).length;
    }
    return { enabled, total };
  }, [activePlan, getPlanToolAccounts, visibleToolIds]);

  const filteredModels = useMemo(() => {
    const q = modelSearch.trim().toLowerCase();
    return activeToolOptions.filter((opt) => {
      if (modelFilter === "checked" && !activeToolEnabledSet.has(opt.id)) return false;
      if (modelFilter === "low_rate" && !isLowRateModel(opt)) return false;
      if (modelFilter === "flagship" && !isFlagshipModel(opt)) return false;
      if (!q) return true;
      return (
        opt.id.toLowerCase().includes(q) ||
        opt.label.toLowerCase().includes(q) ||
        opt.displayName.toLowerCase().includes(q)
      );
    });
  }, [activeToolEnabledSet, activeToolOptions, modelFilter, modelSearch]);

  const isToolRoutable = activeToolId ? isToolGatewayRoutable(activeToolId) : true;
  const unsupportedReason = activeToolId ? gatewayUnsupportedReason(activeToolId) : null;

  const strategyOptions = useMemo(
    () => [
      {
        value: "order" as PoolStrategy,
        label: t("agents.strategy.order.label"),
      },
      {
        value: "quota_first" as PoolStrategy,
        label: t("agents.strategy.quotaFirst.label"),
      },
    ],
    [t]
  );

  const handleToggleModel = (modelId: string) => {
    if (!activePlan || !activeToolId || !isToolRoutable) return;
    const next = activeToolEnabledSet.has(modelId)
      ? activeToolEnabledModelIds.filter((id) => id !== modelId)
      : [...activeToolEnabledModelIds, modelId];
    setPlanToolModels(activePlan.id, activeToolId, next);
  };

  const handleApplyPreset = async () => {
    if (!activeToolId || applyingPreset) return;
    const targetAccountIds = activeToolAccounts.map((a) => a.accountId);
    if (targetAccountIds.length === 0) return;
    setApplyingPreset(true);
    try {
      await applyToolPresetModels(activeToolId, targetAccountIds);
    } finally {
      setApplyingPreset(false);
    }
  };

  const canDeleteActivePlan =
    Boolean(activePlan) && activePlan!.id !== DEFAULT_PLAN_ID && pools.length > 1;

  const activePlanTooltipDesc = activePlan
    ? activePlan.id === DEFAULT_PLAN_ID
      ? t("agents.plan.defaultDesc")
      : localizeBackendError(activePlan.description) || t("agents.plan.customDesc")
    : "";

  const modelSourceItems = useMemo<SourceSwitcherItem[]>(() => {
    if (!activePlan) return [];
    return visibleToolIds.map((tid) => {
      const count = getPlanToolEnabledModelIds(activePlan.id, tid).length;
      return {
        id: tid,
        name: getToolBrandMeta(tid).name,
        badgeText: String(count),
        // 豆包工作是云 Agent 而非模型接口：在切换栏的 tooltip 里先点明，
        // 用户还没进模型页就能知道它和订阅工具不是一回事。
        tooltipSubtitle:
          tid === "doubaowork"
            ? `${t("agents.ui.agentBackendBadge")} · ${t("agents.workspace.modelCountBadge", { count })}`
            : t("agents.workspace.modelCountBadge", { count }),
        highlighted: count > 0,
        isApi: isApiProviderTool(tid),
      };
    });
  }, [activePlan, getPlanToolEnabledModelIds, t, visibleToolIds]);

  const accountSourceItems = useMemo<SourceSwitcherItem[]>(() => {
    if (!activePlan) return [];
    return visibleToolIds.map((tid) => {
      const accs = getPlanToolAccounts(activePlan.id, tid);
      const total = accs.length;
      const enabledCount = accs.filter((a) => a.enabled).length;
      const activeInPlan = getPlanToolEnabledModelIds(activePlan.id, tid).length > 0;
      const hasCooldown = accs.some(
        (a) => typeof a.cooldownUntilMs === "number" && a.cooldownUntilMs > nowMs
      );
      const ratioTone: AccountRatioTone =
        total === 0
          ? "empty"
          : enabledCount === 0
            ? "disabled"
            : enabledCount < total
              ? "partial"
              : "normal";
      const ratioText = `${enabledCount}/${total}`;
      return {
        id: tid,
        name: getToolBrandMeta(tid).name,
        badgeText: ratioText,
        tooltipSubtitle: ratioText,
        highlighted: false,
        isApi: isApiProviderTool(tid),
        ratioTone,
        hasCooldown,
        activeInPlan,
      };
    });
  }, [activePlan, getPlanToolAccounts, getPlanToolEnabledModelIds, nowMs, visibleToolIds]);

  const activeSourceCount = useMemo(
    () => modelSourceItems.filter((item) => item.highlighted).length,
    [modelSourceItems]
  );

  const sourceBarSummaryText = useMemo(() => {
    if (activeTab === "models") {
      return `${activeSourceCount}/${visibleToolIds.length} · ${t("agents.workspace.modelCountBadge", { count: activePlanTotalModels })}`;
    }
    return `${totalAccountCounts.enabled}/${totalAccountCounts.total}`;
  }, [activePlanTotalModels, activeSourceCount, activeTab, t, totalAccountCounts.enabled, totalAccountCounts.total, visibleToolIds.length]);

  const totalBoundAgentsCount = useMemo(
    () => agentBindings.filter((b) => b.mountedPoolIds.length > 0).length,
    [agentBindings]
  );

  return (
    <div
      data-testid="routing-plans-workspace"
      className="flex min-h-0 flex-1 flex-col @3xl:flex-row @3xl:overflow-hidden"
    >
      {/* Left Plan Rail */}
      <aside className="flex w-full shrink-0 flex-col overflow-hidden border-b border-zinc-200/70 bg-zinc-50/55 dark:border-white/[0.06] dark:bg-[var(--surface-sidebar)]/60 @3xl:h-full @3xl:w-[228px] @5xl:w-[244px] @3xl:border-r @3xl:border-b-0">
        <div className="flex shrink-0 items-center justify-between gap-2 border-b border-zinc-200/60 px-3 py-2.5 dark:border-white/[0.06]">
          <div className="flex items-center gap-1.5">
            <Layers className="h-3.5 w-3.5 text-brand-500" aria-hidden="true" />
            <h2 className="text-xs font-semibold text-zinc-800 dark:text-zinc-200">
              {t("agents.workspace.plansTab")}
            </h2>
            <span className="rounded-full bg-zinc-100 px-1.5 py-0.5 text-[10px] font-medium text-zinc-500 dark:bg-zinc-800 dark:text-zinc-400">
              {pools.length}
            </span>
          </div>
          <button
            type="button"
            onClick={() => onOpenCreatePlan(activePlan?.id ?? null)}
            className="btn btn-xs btn-primary gap-1"
            data-testid="plan-rail-new-btn"
          >
            <Plus className="h-3 w-3" aria-hidden="true" />
            {t("agents.plan.newBtn")}
          </button>
        </div>

        <div
          className="min-h-0 max-h-56 flex-1 space-y-1.5 overflow-x-hidden overflow-y-auto p-2 @3xl:max-h-none"
          role="listbox"
          aria-label={t("agents.workspace.plansTab")}
        >
          {pools.map((pool) => {
            const isSelected = activePlan?.id === pool.id;
            const isDefault = pool.id === DEFAULT_PLAN_ID;
            const modelCount = countPoolEnabledModels(pool);
            const activeTools = getPoolActiveToolIds(pool);
            const poolBound = getPlanBoundAgents(pool.id);
            const strategyLabel =
              pool.strategy === "quota_first"
                ? t("agents.workspace.strategyShortQuota")
                : t("agents.workspace.strategyShortOrder");

            return (
              <button
                key={pool.id}
                type="button"
                role="option"
                aria-selected={isSelected}
                onClick={() => onSelectPlanId(pool.id)}
                data-testid={`plan-rail-item-${pool.id}`}
                className={`group relative w-full rounded-xl border px-3 py-2.5 text-left transition ${
                  isSelected
                    ? "qwt-rail-active border-brand-400/70 bg-brand-50/70 shadow-xs dark:border-brand-500/50 dark:bg-brand-950/35"
                    : "border-transparent bg-zinc-50/70 hover:border-zinc-200/80 hover:bg-zinc-100/80 dark:bg-zinc-900/50 dark:hover:border-zinc-800 dark:hover:bg-zinc-800/60"
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="truncate text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                    {localizeBackendError(pool.name)}
                  </span>
                  {isDefault && (
                    <span className="badge badge-neutral shrink-0">
                      {t("agents.workspace.builtinBadge")}
                    </span>
                  )}
                </div>

                <div className="mt-2 flex items-center justify-between gap-2">
                  <div className="flex min-w-0 items-center gap-1.5 truncate text-label-xs text-zinc-500 dark:text-zinc-400">
                    {activeTools.length > 0 && (
                      <span
                        aria-hidden="true"
                        className="inline-flex shrink-0 items-center -space-x-1"
                      >
                        {activeTools.slice(0, 3).map((tid) => (
                          <span
                            key={tid}
                            className="inline-flex h-4 w-4 items-center justify-center rounded-full bg-white ring-1 ring-zinc-200/80 dark:bg-zinc-900 dark:ring-zinc-700"
                          >
                            <UpstreamMemberIcon toolId={tid} size="xs" className="scale-75" />
                          </span>
                        ))}
                      </span>
                    )}
                    <span className="shrink-0 tabular-nums">
                      {t("agents.workspace.modelCountBadge", { count: modelCount })}
                    </span>
                    <span aria-hidden="true">·</span>
                    <span className="truncate">{strategyLabel}</span>
                  </div>

                  {poolBound.length > 0 ? (
                    <AgentAvatarStack
                      agents={poolBound}
                      maxVisible={3}
                      ringClassName={
                        isSelected
                          ? "ring-brand-50 dark:ring-brand-950"
                          : "ring-zinc-50 dark:ring-zinc-900"
                      }
                      testId={`plan-rail-avatars-${pool.id}`}
                    />
                  ) : (
                    <span className="shrink-0 text-[10px] text-zinc-400 dark:text-zinc-500">
                      {t("agents.workspace.unlinkedShort")}
                    </span>
                  )}
                </div>
              </button>
            );
          })}

          {pools.length === 1 && (
            <div
              data-testid="plan-rail-multi-plan-tip"
              className="qwt-dot-grid mt-2 rounded-xl border border-dashed border-zinc-200/90 bg-white/75 p-3 dark:border-zinc-800 dark:bg-zinc-900/45"
            >
              <div className="flex items-center gap-1.5 text-xs font-medium text-zinc-700 dark:text-zinc-200">
                <Sparkles className="h-3.5 w-3.5 shrink-0 text-brand-500" aria-hidden="true" />
                <span>{t("agents.workspace.multiPlanTipTitle")}</span>
              </div>
              <p className="mt-1 text-[11px] leading-relaxed text-zinc-500 dark:text-zinc-400">
                {t("agents.workspace.multiPlanTipDesc")}
              </p>
              <div className="mt-2.5 flex flex-col gap-1.5">
                {activePlan && (
                  <button
                    type="button"
                    onClick={() => onOpenCreatePlan(activePlan.id)}
                    className="btn btn-xs btn-secondary w-full justify-center gap-1.5"
                  >
                    <Copy className="h-3 w-3" aria-hidden="true" />
                    <span>{t("agents.workspace.duplicateCurrentPlanBtn")}</span>
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => onOpenCreatePlan(null)}
                  className="btn btn-xs btn-ghost w-full justify-center gap-1.5 border border-zinc-200/70 dark:border-zinc-800"
                >
                  <Plus className="h-3 w-3" aria-hidden="true" />
                  <span>{t("agents.workspace.createBlankPlanBtn")}</span>
                </button>
              </div>
            </div>
          )}
        </div>

        <div
          data-testid="plan-rail-footer"
          className="flex shrink-0 items-center justify-between gap-2 border-t border-zinc-200/60 px-3 py-2 text-[11px] text-zinc-500 dark:border-white/[0.06] dark:text-zinc-400"
        >
          <span className="truncate">
            {t("agents.workspace.railFooterAgents", {
              bound: totalBoundAgentsCount,
              total: agentBindings.length,
            })}
          </span>
          <span className="shrink-0">
            {t("agents.workspace.railFooterSources", { count: visibleToolIds.length })}
          </span>
        </div>
      </aside>

      {/* Right Plan Editor */}
      {activePlan ? (
        <section
          className="flex min-h-0 min-w-0 flex-1 flex-col bg-[var(--surface-canvas)] @3xl:overflow-hidden"
          data-testid="plan-editor-panel"
        >
          {/* Compact 2-Row Pinned Header + Collapsible Agent Linkage Drawer */}
          <div className="shrink-0 space-y-2 border-b border-zinc-200/70 bg-white/95 px-4 py-2 dark:border-white/[0.06] dark:bg-[var(--surface-card)]">
            {/* Row 1: Title, Badges & Single-Line Actions */}
            <div className="flex items-center justify-between gap-2">
              <div className="flex min-w-0 items-center gap-2">
                <h2
                  title={activePlanTooltipDesc}
                  className="truncate text-sm font-semibold text-zinc-900 dark:text-zinc-100"
                >
                  {localizeBackendError(activePlan.name)}
                </h2>
                {activePlan.id === DEFAULT_PLAN_ID && (
                  <span
                    title={activePlanTooltipDesc}
                    className="shrink-0 rounded-full bg-zinc-100 px-1.5 py-0.5 text-[10px] font-medium text-zinc-600 dark:bg-zinc-800 dark:text-zinc-300"
                  >
                    {t("agents.workspace.builtinBadge")}
                  </span>
                )}
                <span className="shrink-0 rounded-full bg-brand-50 px-2 py-0.5 text-[11px] font-medium text-brand-700 dark:bg-brand-950/60 dark:text-brand-300">
                  {t("agents.workspace.modelCountBadge", { count: activePlanTotalModels })}
                </span>
              </div>

              <div className="flex shrink-0 items-center gap-1 whitespace-nowrap">
                <button
                  type="button"
                  onClick={() => onOpenCreatePlan(activePlan.id)}
                  title={t("agents.plan.duplicateBtn")}
                  className="btn btn-xs btn-secondary gap-1"
                >
                  <Copy className="h-3 w-3" aria-hidden="true" />
                  <span className="hidden @xl:inline">{t("agents.plan.duplicateBtn")}</span>
                </button>
                <button
                  type="button"
                  onClick={() => onOpenRenamePlan(activePlan)}
                  title={t("agents.plan.renameBtn")}
                  className="btn btn-xs btn-secondary gap-1"
                >
                  <Pencil className="h-3 w-3" aria-hidden="true" />
                  <span className="hidden @xl:inline">{t("agents.plan.renameBtn")}</span>
                </button>
                <button
                  type="button"
                  data-testid="plan-clear-all-config-btn"
                  onClick={() => setClearConfirmScope("all")}
                  title={t("agents.plan.clearConfigBtn")}
                  className="btn btn-xs btn-secondary gap-1 text-rose-600 hover:bg-rose-50 dark:text-rose-400 dark:hover:bg-rose-950/40"
                >
                  <RotateCcw className="h-3 w-3" aria-hidden="true" />
                  <span className="hidden @xl:inline">{t("agents.plan.clearConfigBtn")}</span>
                </button>
                <Tooltip
                  content={
                    canDeleteActivePlan
                      ? t("agents.plan.deleteBtn")
                      : t("agents.plan.cannotDeleteDefault")
                  }
                >
                  <button
                    type="button"
                    disabled={!canDeleteActivePlan}
                    onClick={() => canDeleteActivePlan && onOpenDeletePlan(activePlan)}
                    aria-label={t("agents.plan.deleteBtn")}
                    className="btn btn-xs btn-secondary gap-1 text-rose-600 hover:bg-rose-50 disabled:opacity-40 dark:text-rose-400 dark:hover:bg-rose-950/40"
                  >
                    <Trash2 className="h-3 w-3" aria-hidden="true" />
                    <span className="hidden @xl:inline">{t("agents.plan.deleteBtn")}</span>
                  </button>
                </Tooltip>
              </div>
            </div>

            {/* Row 2: 2-Tab Segmented Control + Compact Bound Agents Summary & Drawer Toggle */}
            <div className="flex flex-wrap items-center justify-between gap-2">
              <SegmentedControl
                ariaLabel={t("agents.workspace.planTabsAria")}
                value={activeTab}
                onChange={(val) => onChangeTab(val as "models" | "accounts")}
                options={[
                  {
                    value: "models",
                    label: `${t("agents.workspace.tabModels")} (${activePlanTotalModels})`,
                  },
                  {
                    value: "accounts",
                    label: `${t("agents.workspace.tabAccounts")} (${totalAccountCounts.enabled}/${totalAccountCounts.total})`,
                  },
                ]}
              />

              <button
                type="button"
                data-testid="toggle-linked-agents-btn"
                aria-expanded={linkedAgentsExpanded}
                onClick={() => setLinkedAgentsExpanded((prev) => !prev)}
                className={`inline-flex h-7 shrink-0 items-center gap-2 rounded-lg border px-2 text-xs font-medium whitespace-nowrap transition ${
                  linkedAgentsExpanded
                    ? "border-brand-500/70 bg-brand-600 text-white shadow-xs dark:border-brand-400/60 dark:bg-brand-600"
                    : "border-zinc-200/90 bg-white text-zinc-700 hover:border-zinc-300 hover:bg-zinc-50 dark:border-zinc-700/80 dark:bg-zinc-900/70 dark:text-zinc-200 dark:hover:border-zinc-600 dark:hover:bg-zinc-800/70"
                }`}
              >
                {boundAgents.length > 0 && (
                  <>
                    <AgentAvatarStack
                      agents={boundAgents}
                      maxVisible={4}
                      ringClassName={
                        linkedAgentsExpanded
                          ? "ring-brand-600"
                          : "ring-white dark:ring-zinc-900"
                      }
                      testId="plan-header-agent-avatars"
                    />
                    <span
                      className={`h-3.5 w-px ${
                        linkedAgentsExpanded
                          ? "bg-white/30"
                          : "bg-zinc-200 dark:bg-zinc-700"
                      }`}
                      aria-hidden="true"
                    />
                  </>
                )}
                <span>
                  {linkedAgentsExpanded
                    ? t("agents.workspace.collapseLinkedAgents")
                    : boundAgents.length > 0
                      ? t("agents.workspace.manageLinkedAgents")
                      : t("agents.workspace.linkAgentBtn")}
                </span>
                {boundAgents.length === 0 && !linkedAgentsExpanded && (
                  <span className="rounded-full bg-zinc-100 px-1.5 py-0.5 text-[10px] leading-none text-zinc-500 dark:bg-zinc-800 dark:text-zinc-400">
                    0
                  </span>
                )}
                {linkedAgentsExpanded ? (
                  <ChevronUp className="h-3 w-3" aria-hidden="true" />
                ) : (
                  <ChevronDown className="h-3 w-3 opacity-70" aria-hidden="true" />
                )}
              </button>
            </div>

            {/* Collapsible Bound Agents Linkage Drawer */}
            {linkedAgentsExpanded && (
              <div className="border-t border-zinc-200/70 pt-2 dark:border-zinc-800/80">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-label-xs font-medium text-zinc-600 dark:text-zinc-400">
                    {t("agents.workspace.linkedAgentsLabel")} ({boundAgents.length})
                  </span>
                  <span className="text-[11px] text-zinc-500 dark:text-zinc-400">
                    {boundAgents.length > 0
                      ? t("agents.workspace.planEditSyncHint", { count: boundAgents.length })
                      : t("agents.workspace.planEditNoAgentHint")}
                  </span>
                </div>

                <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
                  {sortedAgentsForLinkage.map((agent) => {
                    const isBound = boundAgentIdSet.has(agent.agentId);
                    const displayName = getAgentDisplayName(agent.agentId, agent.name);
                    return (
                      <div
                        key={agent.agentId}
                        className={`inline-flex items-center overflow-hidden rounded-lg border text-[11px] transition ${
                          isBound
                            ? "border-brand-300/80 bg-brand-50/80 text-brand-800 dark:border-brand-700/70 dark:bg-brand-950/50 dark:text-brand-200"
                            : "border-zinc-200/80 bg-zinc-50/70 text-zinc-600 hover:border-zinc-300 dark:border-zinc-800 dark:bg-zinc-900/50 dark:text-zinc-400 dark:hover:border-zinc-700"
                        }`}
                      >
                        <button
                          type="button"
                          onClick={() =>
                            bindAgentToPlan(agent.agentId, isBound ? null : activePlan.id)
                          }
                          data-testid={`plan-link-agent-${agent.agentId}`}
                          aria-pressed={isBound}
                          className="inline-flex items-center gap-1 px-2 py-0.5 text-left transition hover:bg-black/5 dark:hover:bg-white/5"
                        >
                          <AgentBrandIcon agentId={agent.agentId} size="xs" />
                          <span className="font-medium">{displayName}</span>
                          {isBound ? (
                            <Check className="h-3 w-3 text-brand-600 dark:text-brand-400" aria-hidden="true" />
                          ) : (
                            <Plus className="h-3 w-3 opacity-60" aria-hidden="true" />
                          )}
                        </button>
                        <button
                          type="button"
                          onClick={() => onJumpToAgent(agent.agentId)}
                          title={t("agents.workspace.jumpToAgentTooltip", { agent: displayName })}
                          aria-label={t("agents.workspace.jumpToAgentTooltip", { agent: displayName })}
                          className="border-l border-current/15 px-1.5 py-1 opacity-60 transition hover:bg-black/5 hover:opacity-100 dark:hover:bg-white/5"
                        >
                          <ArrowRight className="h-3 w-3" aria-hidden="true" />
                        </button>
                      </div>
                    );
                  })}
                </div>
              </div>
            )}
          </div>

          {/* Top Compact Pure-Icon Source Bar + Independently Scrollable Content Pane */}
          {visibleToolIds.length === 0 ? (
            <div className="flex min-h-0 flex-1 items-center justify-center p-6">
              {libraryLoading ? (
                <div className="surface-card flex items-center gap-2.5 px-5 py-3.5 text-xs font-medium text-zinc-600 dark:text-zinc-300">
                  <Loader2 className="h-4 w-4 animate-spin text-brand-600 dark:text-brand-400" aria-hidden="true" />
                  <span>{t("agents.ui.loadingSubscriptions")}</span>
                </div>
              ) : (
                <div
                  data-testid="empty-assets-guide"
                  className="qwt-dot-grid flex w-full max-w-xl flex-col items-center gap-4 rounded-2xl border border-zinc-200/80 bg-white/85 px-6 py-7 text-center shadow-card dark:border-white/[0.07] dark:bg-[var(--surface-card)]"
                >
                  {/* Micro-topology anchor: Upstream Source -> Qwitch -> Active Plan */}
                  <div className="flex flex-wrap items-center justify-center gap-2" aria-hidden="true">
                    <span className="inline-flex items-center gap-1.5 rounded-full border border-dashed border-zinc-300 bg-zinc-50/90 px-2.5 py-1 text-[11px] font-medium text-zinc-500 dark:border-zinc-700 dark:bg-zinc-900/60 dark:text-zinc-400">
                      <Layers className="h-3 w-3 opacity-80" />
                      {t("agents.workspace.emptyAssetsSourceNode")}
                    </span>
                    <ArrowRight className="h-3.5 w-3.5 text-zinc-300 dark:text-zinc-600" />
                    <span className="qwt-node qwt-node-sm text-[11px] font-semibold">Q</span>
                    <ArrowRight className="h-3.5 w-3.5 text-zinc-300 dark:text-zinc-600" />
                    <span className="inline-flex max-w-[160px] items-center truncate rounded-full border border-brand-200/80 bg-brand-50/75 px-2.5 py-1 text-[11px] font-medium text-brand-700 dark:border-brand-700/50 dark:bg-brand-950/40 dark:text-brand-300">
                      {localizeBackendError(activePlan.name)}
                    </span>
                  </div>

                  <div className="space-y-1">
                    <h3 className="text-sm font-semibold text-zinc-900 dark:text-zinc-100">
                      {t("agents.workspace.emptyAssetsTitle")}
                    </h3>
                    <p className="mx-auto max-w-md text-xs leading-relaxed text-zinc-500 dark:text-zinc-400">
                      {t("agents.workspace.emptyAssetsDesc")}
                    </p>
                  </div>

                  {onNavigate && (
                    <div className="grid w-full grid-cols-1 gap-2.5 pt-1 text-left sm:grid-cols-2">
                      <button
                        type="button"
                        data-testid="empty-assets-goto-accounts"
                        onClick={() => onNavigate("all")}
                        className="group flex flex-col justify-between gap-3 rounded-xl border border-brand-300/75 bg-brand-50/55 p-3.5 transition-colors hover:border-brand-400 hover:bg-brand-50/90 dark:border-brand-500/35 dark:bg-brand-950/30 dark:hover:border-brand-400/55 dark:hover:bg-brand-950/50"
                      >
                        <div className="flex items-start justify-between gap-2">
                          <span className="flex h-8 w-8 items-center justify-center rounded-lg bg-brand-500/15 text-brand-700 dark:bg-brand-500/20 dark:text-brand-300">
                            <ShieldCheck className="h-4 w-4" aria-hidden="true" />
                          </span>
                          <ArrowRight
                            className="h-3.5 w-3.5 text-brand-600/70 transition-transform group-hover:translate-x-0.5 dark:text-brand-400/80"
                            aria-hidden="true"
                          />
                        </div>
                        <div className="space-y-0.5">
                          <p className="text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                            {t("agents.workspace.emptyAssetsSubTitle")}
                          </p>
                          <p className="text-[11px] leading-relaxed text-zinc-600 dark:text-zinc-400">
                            {t("agents.workspace.emptyAssetsSubDesc")}
                          </p>
                        </div>
                      </button>

                      <button
                        type="button"
                        data-testid="empty-assets-goto-api"
                        onClick={() => onNavigate("api_assets")}
                        className="group flex flex-col justify-between gap-3 rounded-xl border border-zinc-200/85 bg-white p-3.5 transition-colors hover:border-zinc-300 hover:bg-zinc-50/80 dark:border-white/[0.08] dark:bg-zinc-900/50 dark:hover:border-white/[0.15] dark:hover:bg-zinc-900/80"
                      >
                        <div className="flex items-start justify-between gap-2">
                          <span className="flex h-8 w-8 items-center justify-center rounded-lg bg-zinc-100 text-zinc-700 dark:bg-zinc-800 dark:text-zinc-300">
                            <KeyRound className="h-4 w-4" aria-hidden="true" />
                          </span>
                          <ArrowRight
                            className="h-3.5 w-3.5 text-zinc-400 transition-transform group-hover:translate-x-0.5 group-hover:text-zinc-700 dark:text-zinc-500 dark:group-hover:text-zinc-300"
                            aria-hidden="true"
                          />
                        </div>
                        <div className="space-y-0.5">
                          <p className="text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                            {t("agents.workspace.emptyAssetsApiTitle")}
                          </p>
                          <p className="text-[11px] leading-relaxed text-zinc-500 dark:text-zinc-400">
                            {t("agents.workspace.emptyAssetsApiDesc")}
                          </p>
                        </div>
                      </button>
                    </div>
                  )}
                </div>
              )}
            </div>
          ) : (
            <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
              <PlanSourceIconBar
                mode={activeTab}
                items={activeTab === "models" ? modelSourceItems : accountSourceItems}
                activeId={activeToolId}
                summaryText={sourceBarSummaryText}
                onSelect={(tid) => {
                  setActiveToolId(tid);
                  if (activeTab === "models") setModelSearch("");
                }}
              />

              <div
                ref={editorScrollRef}
                className="@container min-h-0 flex-1 overflow-x-hidden overflow-y-auto"
              >
                {/* 内容列跟随编辑区全宽：大屏下模型/账号网格自动增加列数，
                    不再用居中限宽列把内容缩成一条窄带。 */}
                <div className="w-full space-y-2.5 px-3.5 py-2.5 pb-6">
                  {activeTab === "models" ? (
                    /* Tab 1: Model Catalog */
                    <div className="space-y-2.5" data-testid="plan-models-panel">
                      {activeToolId === "doubaowork" && <AgentBackendNotice />}
                      {/* Active Tool Model Catalog Card */}
                  <section className="surface-card space-y-2.5 p-3">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-2">
                        {activeToolId && <UpstreamMemberIcon toolId={activeToolId} size="xs" />}
                        <h3 className="text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                          {activeToolId ? getToolBrandMeta(activeToolId).name : ""}
                        </h3>
                        <span className="rounded-full bg-zinc-100 px-2 py-0.5 text-[11px] text-zinc-600 dark:bg-zinc-800 dark:text-zinc-300">
                          {t("agents.workspace.selectedModelsCount", {
                            selected: activeToolEnabledModelIds.length,
                            total: activeToolOptions.length,
                          })}
                        </span>
                      </div>

                      <div className="flex flex-wrap items-center gap-1.5">
                        {activeToolId && TOOLS_WITH_PRESET.has(activeToolId) && (
                          <button
                            type="button"
                            disabled={applyingPreset}
                            onClick={() => void handleApplyPreset()}
                            className="btn btn-xs btn-secondary gap-1"
                          >
                            <Sparkles className="h-3 w-3" aria-hidden="true" />
                            {t("agents.ui.applyRecommended")}
                          </button>
                        )}
                        <button
                          type="button"
                          disabled={isRefreshingModels}
                          onClick={() => void refreshUpstreamModels({ toolId: activeToolId || undefined })}
                          className="btn btn-xs btn-secondary gap-1"
                        >
                          <RefreshCw
                            className={`h-3 w-3 ${isRefreshingModels ? "animate-spin" : ""}`}
                            aria-hidden="true"
                          />
                          {t("agents.ui.refreshModels")}
                        </button>
                      </div>
                    </div>

                    {!isToolRoutable ? (
                      <div className="rounded-xl border border-amber-200/80 bg-amber-50/70 px-3 py-2 text-xs text-amber-800 dark:border-amber-900/60 dark:bg-amber-950/40 dark:text-amber-200">
                        {unsupportedReason ?? t("agents.ui.toolNotRoutable")}
                      </div>
                    ) : (
                      <>
                        {/* Compact Search + Quick Filters + Bulk Actions */}
                        <div className="flex flex-wrap items-center justify-between gap-1.5">
                          <div className="flex min-w-0 flex-1 flex-wrap items-center gap-1.5">
                            <div className="relative min-w-[150px] max-w-[220px] flex-1">
                              <Search
                                className="pointer-events-none absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-zinc-400"
                                aria-hidden="true"
                              />
                              <input
                                type="text"
                                value={modelSearch}
                                onChange={(e) => setModelSearch(e.target.value)}
                                placeholder={t("agents.ui.searchModelsPlaceholder")}
                                className="field-input h-7 w-full py-1 pl-7 pr-6 text-xs"
                              />
                              {modelSearch && (
                                <button
                                  type="button"
                                  onClick={() => setModelSearch("")}
                                  aria-label={t("common.clear")}
                                  className="absolute right-1.5 top-1/2 -translate-y-1/2 text-zinc-400 transition-colors hover:text-zinc-600 dark:hover:text-zinc-300"
                                >
                                  <X className="h-3 w-3" />
                                </button>
                              )}
                            </div>

                            <div className="flex flex-wrap items-center gap-1">
                              {(
                                [
                                  ["all", t("agents.ui.filterAll")],
                                  ["checked", t("agents.ui.filterChecked")],
                                  ["low_rate", t("agents.ui.filterLowRate")],
                                  ["flagship", t("agents.ui.filterFlagship")],
                                ] as const
                              ).map(([key, label]) => (
                                <button
                                  key={key}
                                  type="button"
                                  onClick={() => setModelFilter(key)}
                                  className={`chip py-0.5 text-label-xs ${
                                    modelFilter === key ? "chip-active" : ""
                                  }`}
                                >
                                  {label}
                                </button>
                              ))}
                            </div>
                          </div>

                          <div className="flex flex-wrap items-center gap-1">
                            <button
                              type="button"
                              onClick={() =>
                                selectAllPlanToolModels(
                                  activePlan.id,
                                  activeToolId,
                                  filteredModels.map((m) => m.id)
                                )
                              }
                              className="btn btn-xs btn-ghost px-1.5"
                            >
                              {t("agents.ui.selectAllCurrent")}
                            </button>
                            <button
                              type="button"
                              onClick={() =>
                                selectLowRatePlanToolModels(activePlan.id, activeToolId)
                              }
                              className="btn btn-xs btn-ghost px-1.5"
                            >
                              {t("agents.ui.selectLowRate")}
                            </button>
                            <button
                              type="button"
                              onClick={() =>
                                invertPlanToolModels(
                                  activePlan.id,
                                  activeToolId,
                                  filteredModels.map((m) => m.id)
                                )
                              }
                              className="btn btn-xs btn-ghost px-1.5"
                            >
                              {t("agents.ui.invertSelection")}
                            </button>
                            <button
                              type="button"
                              onClick={() => clearPlanToolModels(activePlan.id, activeToolId)}
                              className="btn btn-xs btn-ghost px-1.5 text-rose-600 dark:text-rose-400"
                            >
                              {t("agents.ui.clearToolModels")}
                            </button>
                            <button
                              type="button"
                              data-testid="plan-clear-all-models-btn"
                              disabled={activePlanTotalModels === 0}
                              onClick={() => setClearConfirmScope("models")}
                              className="btn btn-xs btn-ghost px-1.5 text-rose-600 disabled:opacity-40 dark:text-rose-400"
                            >
                              {t("agents.ui.clearAllPlanModels")}
                            </button>
                          </div>
                        </div>

                        {/* Compact 2–3 Column Model Grid */}
                        {filteredModels.length === 0 ? (
                          <div className="qwt-dot-grid flex flex-col items-center justify-center gap-2 rounded-xl border border-dashed border-zinc-200/90 bg-zinc-50/40 px-4 py-8 text-center dark:border-zinc-800 dark:bg-zinc-900/25">
                            <span className="flex h-8 w-8 items-center justify-center rounded-lg bg-zinc-100 text-zinc-500 dark:bg-zinc-800 dark:text-zinc-400">
                              <Search className="h-4 w-4" aria-hidden="true" />
                            </span>
                            <p className="text-xs text-zinc-500 dark:text-zinc-400">
                              {t("agents.ui.noMatchingModels")}
                            </p>
                            {modelSearch.trim().length > 0 && (
                              <button
                                type="button"
                                onClick={() => setModelSearch("")}
                                className="btn btn-xs btn-secondary"
                              >
                                {t("agents.ui.clearModelSearch")}
                              </button>
                            )}
                          </div>
                        ) : (
                          <div className="grid gap-1.5 [grid-template-columns:repeat(auto-fill,minmax(min(300px,100%),1fr))]">
                            {filteredModels.map((opt) => {
                              const checked = activeToolEnabledSet.has(opt.id);
                              const specText = formatModelSpec(opt);
                              const specTitle = formatModelSpecTitle(opt);
                              return (
                                <button
                                  key={opt.id}
                                  type="button"
                                  aria-pressed={checked}
                                  onClick={() => handleToggleModel(opt.id)}
                                  data-testid={`plan-model-card-${opt.id}`}
                                  className={`group flex items-start gap-2 rounded-lg border px-2.5 py-2 text-left transition ${
                                    checked
                                      ? "border-brand-400/75 bg-brand-50/55 shadow-2xs dark:border-brand-500/50 dark:bg-brand-950/35"
                                      : "border-zinc-200/80 bg-zinc-50/50 hover:border-zinc-300 hover:bg-white dark:border-zinc-800 dark:bg-zinc-900/40 dark:hover:border-zinc-700 dark:hover:bg-zinc-800/60"
                                  }`}
                                >
                                  <span
                                    className="ledger-check mt-0.5 shrink-0"
                                    data-checked={checked ? "true" : "false"}
                                    aria-hidden="true"
                                  >
                                    {checked && <Check className="h-2.5 w-2.5 stroke-[3]" />}
                                  </span>
                                  <div className="min-w-0 flex-1">
                                    <div className="flex items-center gap-1.5">
                                      <span className="truncate text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                                        {opt.label}
                                      </span>
                                      {opt.isFree && (
                                        <span className="badge badge-success shrink-0">
                                          {t("agents.ui.freeBadge")}
                                        </span>
                                      )}
                                      {!opt.isFree && typeof opt.creditMultiplier === "number" && (
                                        <span className="badge badge-neutral shrink-0 font-mono tabular-nums">
                                          {opt.creditMultiplier}x
                                        </span>
                                      )}
                                      {activeToolId === "doubaowork" && (
                                        // 与同页面的云 Agent 横幅呼应：逐个模型也标一次，
                                        // 避免用户只扫卡片、没看横幅就以为它是普通模型。
                                        <span className="badge badge-warn shrink-0 text-[10px]">
                                          {t("agents.ui.agentBackendTextOnly")}
                                        </span>
                                      )}
                                    </div>
                                    <div className="mt-0.5 flex items-center justify-between gap-2">
                                      <span className="min-w-0 truncate font-mono text-[11px] text-zinc-500 dark:text-zinc-400">
                                        {opt.id}
                                      </span>
                                      {specText && (
                                        <span
                                          title={specTitle ?? undefined}
                                          className="shrink-0 font-mono text-[10px] tabular-nums text-zinc-400 dark:text-zinc-500"
                                        >
                                          {specText}
                                        </span>
                                      )}
                                    </div>
                                  </div>
                                </button>
                              );
                            })}
                          </div>
                        )}
                      </>
                    )}
                  </section>
                </div>
              ) : (
                /* Tab 2: Account Scheduling */
                <div className="space-y-2.5" data-testid="plan-accounts-panel">
                  {/* Compact Routing Rules Strip */}
                  <section className="surface-card flex flex-wrap items-center justify-between gap-2.5 p-2.5">
                    <div className="flex flex-wrap items-center gap-2.5">
                      <SegmentedControl
                        ariaLabel={t("agents.ui.strategyAria")}
                        value={activePlan.strategy === "quota_first" ? "quota_first" : "order"}
                        onChange={(val) =>
                          updatePlanToolRoutingOptions(activePlan.id, activeToolId, {
                            strategy: val as PoolStrategy,
                          })
                        }
                        options={strategyOptions}
                      />

                      <label className="inline-flex cursor-pointer items-center gap-1.5 text-xs text-zinc-700 dark:text-zinc-300">
                        <input
                          type="checkbox"
                          checked={Boolean(activePlan.skipActiveClientAccount)}
                          onChange={(e) =>
                            updatePlanToolRoutingOptions(activePlan.id, activeToolId, {
                              skipActiveClientAccount: e.target.checked,
                            })
                          }
                          className="rounded border-zinc-300 text-brand-600 focus:ring-brand-500"
                        />
                        <span>{t("agents.ui.skipActiveClient")}</span>
                      </label>
                    </div>

                    <label className="inline-flex items-center gap-1.5 text-xs text-zinc-600 dark:text-zinc-400">
                      <span>{t("agents.ui.cooldownLabel")}</span>
                      <select
                        value={activePlan.cooldownSeconds ?? 180}
                        onChange={(e) =>
                          updatePlanToolRoutingOptions(activePlan.id, activeToolId, {
                            cooldownSeconds: Number(e.target.value),
                          })
                        }
                        className="field-input h-7 py-0.5 text-xs"
                      >
                        {[60, 180, 300, 600].map((sec) => (
                          <option key={sec} value={sec}>
                            {sec}s
                          </option>
                        ))}
                      </select>
                    </label>
                  </section>

                  {/* Account Priority Queue */}
                  <section className="surface-card space-y-2.5 p-3">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-2">
                        {activeToolId && <UpstreamMemberIcon toolId={activeToolId} size="xs" />}
                        <h3 className="text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                          {activeToolId ? getToolBrandMeta(activeToolId).name : ""}{" "}
                          {t("agents.workspace.accountQueueSuffix")}
                        </h3>
                      </div>

                      {activeToolAccounts.length > 0 && (
                        <div className="flex flex-wrap items-center gap-1">
                          <button
                            type="button"
                            onClick={() =>
                              setAllPlanToolAccountsEnabled(activePlan.id, activeToolId, "all")
                            }
                            className="btn btn-xs btn-ghost px-1.5"
                          >
                            {t("agents.ui.enableAllAccounts")}
                          </button>
                          <button
                            type="button"
                            onClick={() =>
                              setAllPlanToolAccountsEnabled(
                                activePlan.id,
                                activeToolId,
                                "primary_only"
                              )
                            }
                            className="btn btn-xs btn-ghost px-1.5"
                          >
                            {t("agents.ui.primaryOnly")}
                          </button>
                          <button
                            type="button"
                            onClick={() => sortPlanToolAccountsByQuota(activePlan.id, activeToolId)}
                            className="btn btn-xs btn-ghost gap-1 px-1.5"
                          >
                            <ArrowDownWideNarrow className="h-3 w-3" aria-hidden="true" />
                            {t("agents.ui.sortByQuota")}
                          </button>
                        </div>
                      )}
                    </div>

                    {activeToolAccounts.length === 0 ? (
                      <div className="qwt-dot-grid flex flex-col items-center justify-center gap-2 rounded-xl border border-dashed border-zinc-200/90 bg-zinc-50/40 px-4 py-8 text-center dark:border-zinc-800 dark:bg-zinc-900/25">
                        <span className="flex h-8 w-8 items-center justify-center rounded-lg bg-zinc-100 text-zinc-500 dark:bg-zinc-800 dark:text-zinc-400">
                          {activeToolId.startsWith("api_") ? (
                            <KeyRound className="h-4 w-4" aria-hidden="true" />
                          ) : (
                            <ShieldCheck className="h-4 w-4" aria-hidden="true" />
                          )}
                        </span>
                        <p className="text-xs text-zinc-500 dark:text-zinc-400">
                          {t("agents.ui.noAccountsForTool")}
                        </p>
                        {onNavigate && (
                          <button
                            type="button"
                            onClick={() =>
                              onNavigate(activeToolId.startsWith("api_") ? "api_assets" : "all")
                            }
                            className="btn btn-xs btn-secondary gap-1"
                          >
                            <span>
                              {activeToolId.startsWith("api_")
                                ? t("agents.workspace.emptyAssetsApiTitle")
                                : t("agents.workspace.emptyAssetsSubTitle")}
                            </span>
                            <ArrowRight className="h-3 w-3" aria-hidden="true" />
                          </button>
                        )}
                      </div>
                    ) : (
                      <div className="grid gap-2 [grid-template-columns:repeat(auto-fill,minmax(min(380px,100%),1fr))]">
                        {activeToolAccounts.map((acc, idx) => {
                          const isPrimary = idx === 0;
                          const quotaStr = localizedQuotaText(acc, t);
                          const orderLabel = String(idx + 1).padStart(2, "0");
                          const quotaPct =
                            typeof acc.quotaPercent === "number" && Number.isFinite(acc.quotaPercent)
                              ? Math.max(0, Math.min(100, Math.round(acc.quotaPercent)))
                              : null;

                          return (
                            <div
                              key={acc.accountId}
                              data-testid={`plan-account-card-${acc.accountId}`}
                              className={`flex flex-col justify-between gap-2 rounded-xl border p-2.5 transition ${
                                acc.enabled
                                  ? isPrimary
                                    ? "border-brand-300/80 bg-brand-50/40 dark:border-brand-700/60 dark:bg-brand-950/25"
                                    : "border-zinc-200/80 bg-white dark:border-zinc-800 dark:bg-zinc-900/50"
                                  : "border-zinc-200/60 bg-zinc-50/60 opacity-65 dark:border-zinc-800/60 dark:bg-zinc-950/40"
                              }`}
                            >
                              <div className="flex items-start justify-between gap-2">
                                <div className="min-w-0 flex-1">
                                  <div className="flex flex-wrap items-center gap-1.5">
                                    {isPrimary ? (
                                      <span className="badge badge-warn gap-1 font-semibold">
                                        <Crown className="h-3 w-3" aria-hidden="true" />
                                        {t("agents.ui.primaryBadge")}
                                      </span>
                                    ) : (
                                      <span className="rounded-md bg-zinc-100 px-1.5 py-0.5 font-mono text-[10px] font-semibold tabular-nums text-zinc-500 dark:bg-zinc-800 dark:text-zinc-400">
                                        {orderLabel}
                                      </span>
                                    )}
                                    <span className="truncate text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                                      {accountDisplayLabel(acc, t)}
                                    </span>
                                    {acc.isActiveOnClient && (
                                      <span className="badge badge-info">
                                        {t("agents.ui.activeOnClientBadge")}
                                      </span>
                                    )}
                                    <AccountCooldownBadge cooldownUntilMs={acc.cooldownUntilMs} />
                                  </div>
                                  <div className="mt-1 flex flex-wrap items-center gap-2 text-label-xs text-zinc-500 dark:text-zinc-400">
                                    {acc.uidMasked && <span className="font-mono">{acc.uidMasked}</span>}
                                    {quotaStr && <span className="tabular-nums">{quotaStr}</span>}
                                  </div>
                                  {quotaPct !== null && (
                                    <div className="meter meter-sm mt-1.5 max-w-[180px]">
                                      <div
                                        className="meter-fill"
                                        data-tone={
                                          !acc.enabled
                                            ? "muted"
                                            : quotaPct <= 15
                                              ? "critical"
                                              : quotaPct <= 35
                                                ? "low"
                                                : undefined
                                        }
                                        style={{ transform: `scaleX(${Math.max(0, Math.min(100, quotaPct)) / 100})` }}
                                      />
                                    </div>
                                  )}
                                </div>

                                <button
                                  type="button"
                                  aria-pressed={acc.enabled}
                                  onClick={() =>
                                    togglePlanToolAccountEnabled(
                                      activePlan.id,
                                      activeToolId,
                                      acc.accountId
                                    )
                                  }
                                  className={`shrink-0 rounded-lg px-2 py-0.5 text-label-xs font-medium transition ${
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

                              <div className="flex items-center justify-between gap-2 border-t border-zinc-200/60 pt-1.5 dark:border-zinc-800/60">
                                <div className="flex items-center gap-1">
                                  {!isPrimary && (
                                    <button
                                      type="button"
                                      onClick={() =>
                                        promotePlanToolPrimaryAccount(
                                          activePlan.id,
                                          activeToolId,
                                          acc.accountId
                                        )
                                      }
                                      className="btn btn-xs btn-ghost gap-1 text-amber-700 dark:text-amber-300"
                                    >
                                      <Crown className="h-3 w-3" aria-hidden="true" />
                                      {t("agents.ui.setAsPrimary")}
                                    </button>
                                  )}
                                </div>

                                <div className="flex items-center gap-1">
                                  <button
                                    type="button"
                                    disabled={idx === 0}
                                    onClick={() =>
                                      reorderPlanToolAccount(
                                        activePlan.id,
                                        activeToolId,
                                        acc.accountId,
                                        "up"
                                      )
                                    }
                                    aria-label={t("agents.ui.moveUp")}
                                    className="btn btn-xs btn-ghost px-1.5 disabled:opacity-30"
                                  >
                                    <ArrowUp className="h-3 w-3" />
                                  </button>
                                  <button
                                    type="button"
                                    disabled={idx === activeToolAccounts.length - 1}
                                    onClick={() =>
                                      reorderPlanToolAccount(
                                        activePlan.id,
                                        activeToolId,
                                        acc.accountId,
                                        "down"
                                      )
                                    }
                                    aria-label={t("agents.ui.moveDown")}
                                    className="btn btn-xs btn-ghost px-1.5 disabled:opacity-30"
                                  >
                                    <ArrowDown className="h-3 w-3" />
                                  </button>
                                </div>
                              </div>
                            </div>
                          );
                        })}
                      </div>
                    )}
                  </section>
                </div>
              )}
                </div>
              </div>
            </div>
          )}
        </section>
      ) : (
        <section className="flex min-h-0 flex-1 flex-col items-center justify-center gap-3 bg-[var(--surface-canvas)] p-10 text-center">
          <p className="text-sm font-medium text-zinc-700 dark:text-zinc-300">
            {t("agents.workspace.noPlansYet")}
          </p>
          <button
            type="button"
            onClick={() => onOpenCreatePlan(null)}
            className="btn btn-sm btn-primary gap-1.5"
          >
            <Plus className="h-3.5 w-3.5" aria-hidden="true" />
            {t("agents.plan.newBtn")}
          </button>
        </section>
      )}

      <ConfirmDialog
        open={clearConfirmScope !== null && Boolean(activePlan)}
        danger
        title={
          clearConfirmScope === "all"
            ? t("agents.plan.clearAllConfigTitle")
            : t("agents.plan.clearAllModelsTitle")
        }
        description={
          !activePlan
            ? ""
            : clearConfirmScope === "all"
              ? boundAgents.length > 0
                ? t("agents.plan.clearAllConfigDesc", {
                    plan: localizeBackendError(activePlan.name),
                    models: activePlanTotalModels,
                    agents: boundAgents.length,
                  })
                : t("agents.plan.clearAllConfigDescNoAgents", {
                    plan: localizeBackendError(activePlan.name),
                    models: activePlanTotalModels,
                  })
              : boundAgents.length > 0
                ? t("agents.plan.clearAllModelsDesc", {
                    plan: localizeBackendError(activePlan.name),
                    models: activePlanTotalModels,
                    agents: boundAgents.length,
                  })
                : t("agents.plan.clearAllModelsDescNoAgents", {
                    plan: localizeBackendError(activePlan.name),
                    models: activePlanTotalModels,
                  })
        }
        confirmLabel={
          clearConfirmScope === "all"
            ? t("agents.plan.clearAllConfigConfirm")
            : t("agents.plan.clearAllModelsConfirm")
        }
        onConfirm={() => {
          if (activePlan && clearConfirmScope) {
            clearPlanConfig(activePlan.id, clearConfirmScope);
          }
          setClearConfirmScope(null);
        }}
        onCancel={() => setClearConfirmScope(null)}
      />
    </div>
  );
}
