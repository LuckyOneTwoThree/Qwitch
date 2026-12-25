import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  Activity,
  AlertTriangle,
  Bot,
  ChevronRight,
  Download,
  Gauge,
  Info,
  Layers,
  ShieldCheck,
  SlidersHorizontal,
  Sparkles,
  Trash2,
} from "lucide-react";
import { Modal, ModalBody, ModalFooter, ModalHeader } from "../ui/Modal";
import { SegmentedControl } from "../ui/SegmentedControl";
import { SelectMenu } from "../ui/SelectMenu";
import { StatCard } from "../ui/StatCard";
import { EmptyState } from "../ui/EmptyState";
import { Skeleton } from "../ui/Skeleton";
import { Tooltip } from "../ui/Tooltip";
import { OverflowMenu } from "../ui/OverflowMenu";
import { ConfirmDialog } from "../ui/ConfirmDialog";
import { useStaggerEntrance } from "../ui/gsap";
import { useOptionalQwitch, useToastActions } from "../../context/QwitchContext";
import {
  usePoolActions,
  usePoolBindings,
} from "../../context/usePoolPrototypeStore";
import { useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import { getAgentDisplayName, getToolBrandMeta, getToolDisplayOrder } from "../../domain/toolRegistry";
import type { AccountPool, TargetAgentId } from "../../types/pool";
import type {
  ApiModelPriceEntry,
  GatewayUsageOverview,
  UsageBreakdownRow,
  UsagePurgeRequest,
  UsagePurgeResult,
  UsagePurgeScope,
} from "../../types/usage";
import { UsageTrendChart } from "./UsageTrendChart";
import { UsageBreakdownTable } from "./UsageBreakdownTable";
import { cacheKpiState, computeSuccessRate, formatSuccessRate } from "./usageFormat";

type DimensionTab = "account" | "pool" | "agent" | "model" | "tool";

function formatCompact(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return String(Math.round(n));
}

function formatDurationMs(ms: number): string {
  if (ms <= 0) return "—";
  if (ms >= 1000) return `${(ms / 1000).toFixed(1)}s`;
  return `${Math.round(ms)}ms`;
}

const EMPTY_PRICE: ApiModelPriceEntry = {
  inputPer1m: 0,
  outputPer1m: 0,
  cacheReadPer1m: null,
  currency: "USD",
};

/**
 * 单价弹窗里的一行。
 *
 * 左侧是模型标识与"这个模型还活着吗"的证据（最近调用日期 / 已删除徽标），
 * 右侧是输入组与「移除」。移除必须是**显式动作**：旧版本只能靠"把价格清零再保存"，
 * 而列表又来自历史用量，于是清完还显示，用户会以为删除失败。
 */
function ApiPricingRow({
  model,
  entry,
  live,
  lastSeen,
  onChange,
  onRemove,
}: {
  model: string;
  entry: ApiModelPriceEntry;
  live: boolean;
  lastSeen: string;
  onChange: (next: ApiModelPriceEntry) => void;
  onRemove: () => void;
}) {
  const { t } = useI18n();
  return (
    <div className="rounded-card border border-zinc-200 p-3 text-xs dark:border-zinc-700">
      <div className="mb-2 flex items-start justify-between gap-2">
        <div className="min-w-0">
          <div className="flex items-center gap-1.5">
            <span className="truncate font-mono font-semibold text-zinc-800 dark:text-zinc-200">
              {model}
            </span>
            {!live && <span className="badge badge-neutral">{t("usage.deletedBadge")}</span>}
          </div>
          <div className="mt-0.5 text-[11px] text-zinc-400">
            {lastSeen
              ? t("usage.pricingLastSeen", { date: lastSeen })
              : t("usage.pricingNeverUsed")}
          </div>
        </div>
        <button
          type="button"
          onClick={onRemove}
          className="btn btn-icon btn-ghost shrink-0 text-zinc-400 hover:text-rose-600 dark:hover:text-rose-400"
          aria-label={t("usage.pricingRemoveAria", { model })}
          title={t("usage.pricingRemove")}
        >
          <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
        </button>
      </div>
      <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
        <label className="block">
          <span className="text-[11px] text-zinc-500">{t("usage.pricingInput")}</span>
          <input
            type="number"
            step="0.01"
            min="0"
            value={entry.inputPer1m}
            onChange={(e) => {
              const raw = Number(e.target.value);
              onChange({ ...entry, inputPer1m: Number.isFinite(raw) && raw >= 0 ? raw : 0 });
            }}
            className="field-input mt-1 w-full"
          />
        </label>
        <label className="block">
          <span className="text-[11px] text-zinc-500">{t("usage.pricingOutput")}</span>
          <input
            type="number"
            step="0.01"
            min="0"
            value={entry.outputPer1m}
            onChange={(e) => {
              const raw = Number(e.target.value);
              onChange({ ...entry, outputPer1m: Number.isFinite(raw) && raw >= 0 ? raw : 0 });
            }}
            className="field-input mt-1 w-full"
          />
        </label>
        <label className="block">
          <span className="text-[11px] text-zinc-500">{t("usage.pricingCacheRead")}</span>
          <input
            type="number"
            step="0.01"
            min="0"
            value={entry.cacheReadPer1m ?? ""}
            onChange={(e) => {
              const rawStr = e.target.value.trim();
              if (!rawStr) {
                onChange({ ...entry, cacheReadPer1m: null });
                return;
              }
              const raw = Number(rawStr);
              onChange({
                ...entry,
                cacheReadPer1m: Number.isFinite(raw) && raw >= 0 ? raw : 0,
              });
            }}
            className="field-input mt-1 w-full"
          />
        </label>
        <label className="block">
          <span className="text-[11px] text-zinc-500">{t("usage.pricingCurrency")}</span>
          <select
            value={entry.currency || "USD"}
            onChange={(e) => onChange({ ...entry, currency: e.target.value })}
            className="field-input mt-1 w-full"
          >
            <option value="USD">USD</option>
            <option value="CNY">CNY</option>
          </select>
        </label>
      </div>
    </div>
  );
}

export function GatewayUsagePanel({
  pools,
  isTauriRuntime,
  refreshToken,
}: {
  pools: AccountPool[];
  isTauriRuntime: boolean;
  /**
   * 外部刷新信号。
   *
   * 路由观测页顶部本来就有一个「刷新」按钮（刷工作区快照），
   * 用量面板此前又自带一个「刷新」按钮（刷用量统计）——
   * 同一屏两个含义相近的按钮，是用户犹豫该点哪个的根源。
   * 现在顶部按钮同时打上这个信号，用量面板自己不再重复提供刷新入口。
   */
  refreshToken?: number;
}) {
  const { t, formatNumber, resolvedLocale } = useI18n();
  const { showToast } = useToastActions();
  const qwitchCtx = useOptionalQwitch();
  const apiProviders = useMemo(() => qwitchCtx?.apiProviders ?? [], [qwitchCtx?.apiProviders]);
  const { agentBindings } = usePoolBindings();
  const { refreshWorkspace } = usePoolActions();

  /** 观测取数请求序号：只让最后一次请求落地。 */
  const overviewSeqRef = useRef(0);

  const [days, setDays] = useState<1 | 7 | 30>(7);
  const [agentFilter, setAgentFilter] = useState<"all" | TargetAgentId>("all");
  const [poolFilter, setPoolFilter] = useState<string>("all");
  const [toolFilter, setToolFilter] = useState<string>("all");
  const [dimTab, setDimTab] = useState<DimensionTab>("account");
  const [overview, setOverview] = useState<GatewayUsageOverview | null>(null);
  const [loading, setLoading] = useState(false);
  /** 首次取数中：显示骨架屏；之后的刷新保留旧数据，避免闪空 */
  const [initialLoading, setInitialLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);

  const [pricingOpen, setPricingOpen] = useState(false);
  const [pricingDraft, setPricingDraft] = useState<Record<string, ApiModelPriceEntry>>({});
  /** 只有成功读取过磁盘单价才允许保存，避免读取失败时用空草稿整份覆盖。 */
  const [pricingLoaded, setPricingLoaded] = useState(false);
  const [savingPricing, setSavingPricing] = useState(false);
  /** 已删除厂商的历史模型默认折叠：它们不该和"当前可配置模型"平铺在一起 */
  const [historyExpanded, setHistoryExpanded] = useState(false);
  const [pricingRemoveTarget, setPricingRemoveTarget] = useState<string | null>(null);

  const [purgeOpen, setPurgeOpen] = useState(false);
  const [purgeScope, setPurgeScope] = useState<UsagePurgeScope>("last30");
  const [purgeIncludeTraces, setPurgeIncludeTraces] = useState(true);
  const [purgeIncludePricing, setPurgeIncludePricing] = useState(false);
  const [purgeBusy, setPurgeBusy] = useState(false);

  /**
   * KPI 卡的入场编排。
   *
   * 四张指标卡按序淡入上移，而不是同时出现——同时出现会被读成
   * 「一个整体模块」，按序出现才读成「四张独立指标」。
   * 幅度很小（6px / 0.035s 间隔），符合全站「动效不制造噪音」的约定。
   */
  const rootRef = useRef<HTMLDivElement | null>(null);
  useStaggerEntrance(rootRef, "[data-stat-card]", initialLoading ? "loading" : "ready", {
    limit: 6,
    stagger: 0.035,
    y: 6,
  });

  const fetchOverview = useCallback(async () => {
    if (!isTauriRuntime) {
      setInitialLoading(false);
      return;
    }
    // 筛选/刷新可能并发触发；只允许最后一次请求落地，避免旧响应覆盖新筛选结果，
    // 也避免旧请求提前清掉 loading 状态。
    const seq = ++overviewSeqRef.current;
    setLoading(true);
    setLoadError(null);
    try {
      const data = await invoke<GatewayUsageOverview>("get_gateway_usage_overview_cmd", {
        days,
        agentId: agentFilter === "all" ? null : agentFilter,
        poolId: poolFilter === "all" ? null : poolFilter,
        toolId: toolFilter === "all" ? null : toolFilter,
      });
      if (seq !== overviewSeqRef.current) return;
      setOverview(data);
    } catch (err) {
      if (seq !== overviewSeqRef.current) return;
      setLoadError(localizeBackendError(String(err)));
      showToast(localizeBackendError(String(err)), "error");
    } finally {
      if (seq === overviewSeqRef.current) {
        setLoading(false);
        setInitialLoading(false);
      }
    }
  }, [agentFilter, days, isTauriRuntime, poolFilter, showToast, toolFilter]);

  /**
   * 取数 effect。
   *
   * refreshToken 只作为「外部要求重新取数」的信号，不参与请求参数，
   * 因此它挂在 effect 上而不是 fetchOverview 的依赖里——
   * 放进 useCallback 会被 exhaustive-deps 判为多余依赖。
   */
  useEffect(() => {
    void fetchOverview();
  }, [fetchOverview, refreshToken]);

  const handleOpenPricing = async () => {
    if (!isTauriRuntime) return;
    try {
      const current = await invoke<Record<string, ApiModelPriceEntry>>("get_api_model_pricing_cmd");
      setPricingDraft(current ?? {});
      setPricingLoaded(true);
      setPricingOpen(true);
    } catch (err) {
      // 读取失败时绝不能以空草稿打开：用户一旦点保存就会清空全部单价。
      setPricingLoaded(false);
      showToast(localizeBackendError(String(err)), "error");
    }
  };

  const handleSavePricing = async () => {
    if (!pricingLoaded) return;
    setSavingPricing(true);
    try {
      await invoke("save_api_model_pricing_cmd", { pricing: pricingDraft });
      showToast(t("usage.pricingSaved"), "success");
      setPricingOpen(false);
      await fetchOverview();
    } catch (err) {
      showToast(localizeBackendError(String(err)), "error");
    } finally {
      setSavingPricing(false);
    }
  };

  /**
   * 显式移除一条参考单价。
   *
   * 旧路径只有"把三个输入框清空再保存"这一种隐式删除，
   * 而且删掉之后模型依旧留在列表里（列表来自历史用量），
   * 于是用户得到的是"删了还在、再删也没用"的体验。
   */
  const handleRemovePricing = async (modelId: string) => {
    try {
      await invoke<boolean>("delete_api_model_pricing_cmd", { model: modelId });
      setPricingDraft((prev) => {
        const next = { ...prev };
        delete next[modelId];
        return next;
      });
      setPricingRemoveTarget(null);
      showToast(t("usage.pricingRemoved", { model: modelId }), "success");
      // 必须回刷 overview：条目删掉后仍会在列表里（它还有历史调用），
      // 但 `price` 需要跟着变成空，否则弹窗会继续显示刚刚删掉的那组数字。
      await fetchOverview();
    } catch (err) {
      showToast(localizeBackendError(String(err)), "error");
    }
  };

  const handlePurge = async () => {
    setPurgeBusy(true);
    try {
      const request: UsagePurgeRequest = {
        scope: purgeScope,
        includeTraces: purgeIncludeTraces,
        includePricing: purgeIncludePricing,
        // 与页面筛选器保持一致：清的就是此刻看得见的那批数据。
        toolId: toolFilter === "all" ? null : toolFilter,
        agentId: agentFilter === "all" ? null : agentFilter,
        poolId: poolFilter === "all" ? null : poolFilter,
        model: null,
      };
      const result = await invoke<UsagePurgeResult>("purge_gateway_usage_cmd", { request });
      setPurgeOpen(false);
      if (
        result.deletedDailyRows === 0 &&
        result.deletedTraceRows === 0 &&
        result.deletedPricingEntries === 0
      ) {
        showToast(t("usage.purgeEmpty"), "info");
      } else {
        showToast(
          t("usage.purgeDone", {
            daily: formatNumber(result.deletedDailyRows),
            traces: formatNumber(result.deletedTraceRows),
            pricing: formatNumber(result.deletedPricingEntries),
          }),
          "success"
        );
      }
      await Promise.all([
        fetchOverview(),
        purgeIncludeTraces || result.deletedTraceRows > 0
          ? Promise.resolve(refreshWorkspace?.())
          : Promise.resolve(false),
      ]);
    } catch (err) {
      showToast(localizeBackendError(String(err)), "error");
    } finally {
      setPurgeBusy(false);
    }
  };

  const handleExportCsv = async () => {
    if (!isTauriRuntime) return;
    try {
      const saved = await invoke<string | null>("export_gateway_usage_csv_cmd", {
        days,
        agentId: agentFilter === "all" ? null : agentFilter,
        poolId: poolFilter === "all" ? null : poolFilter,
        toolId: toolFilter === "all" ? null : toolFilter,
      });
      if (saved) {
        showToast(t("usage.exportCsvSuccess", { path: saved }), "success");
      }
    } catch (err) {
      showToast(localizeBackendError(String(err)), "error");
    }
  };

  const kpi = overview?.kpi;
  const cacheEligibleCount = kpi?.cacheEligibleCount ?? kpi?.measuredCount ?? 0;
  const cacheUnknownCount = kpi?.cacheUnknownCount ?? 0;
  const cacheState = cacheKpiState(kpi);
  const cacheExcludedHint =
    cacheUnknownCount > 0
      ? t("usage.kpiCacheExcluded", { count: formatNumber(cacheUnknownCount) })
      : null;
  const trend = useMemo(() => overview?.trend ?? [], [overview?.trend]);

  /**
   * 单价弹窗的两组模型。
   *
   * `live` 由后端按 `api_providers` 表判定——厂商删了，它就不再是"当前模型"。
   * 这一条判定就是"删过的 API 厂商为什么还显示"的正面回答：
   * 历史账本不删（那是特性），但"当前可配置清单"必须只由存活厂商构成。
   */
  const apiOptions = useMemo(() => overview?.apiModelOptions ?? [], [overview?.apiModelOptions]);
  const currentOptions = useMemo(() => apiOptions.filter((o) => o.live), [apiOptions]);
  const historyOptions = useMemo(() => apiOptions.filter((o) => !o.live), [apiOptions]);
  const pricingEntryFor = useCallback(
    (option: { model: string; price?: ApiModelPriceEntry | null }) =>
      pricingDraft[option.model] ?? option.price ?? EMPTY_PRICE,
    [pricingDraft]
  );

  const activeRows: UsageBreakdownRow[] = useMemo(() => {
    if (!overview) return [];
    switch (dimTab) {
      case "pool":
        return overview.byPool.map((row) => ({
          ...row,
          label: localizeBackendError(row.label, 0, resolvedLocale),
        }));
      case "agent":
        return overview.byAgent;
      case "model":
        return overview.byModel;
      case "tool":
        // 后端只回 tool_id；品牌名是前端 i18n 的知识，这里覆盖显示名。
        // 已删除厂商没有品牌条目时会回落到原始 id，配合「已删除」徽标即可读懂。
        return overview.byTool.map((row) => ({
          ...row,
          label: getToolBrandMeta(row.toolId).name || row.toolId,
        }));
      default:
        return overview.byAccount.map((row) => ({
          ...row,
          label: localizeBackendError(row.label, 0, resolvedLocale),
        }));
    }
  }, [dimTab, overview, resolvedLocale]);

  const maxRowTokens = useMemo(
    () => Math.max(1, ...activeRows.map((r) => r.totalTokens + r.estimatedTokens)),
    [activeRows]
  );

  /**
   * 成功率：没有请求时是「未知」而不是「100%」；
   * 且四舍五入不得掩盖失败信号（详见 usageFormat.formatSuccessRate）。
   */
  const successRate = computeSuccessRate(kpi?.successCount ?? 0, kpi?.totalRequests ?? 0);
  const successRateText = formatSuccessRate(kpi?.successCount ?? 0, kpi?.totalRequests ?? 0);

  const toolOptions = useMemo(() => {
    const base = [
      { value: "all", label: t("usage.allTools") },
      ...getToolDisplayOrder().map((toolId) => ({
        value: toolId,
        label: getToolBrandMeta(toolId).name,
      })),
    ];
    for (const p of apiProviders) {
      base.push({ value: p.id, label: p.name });
    }
    // 已删除厂商的历史仍在账本里：不给它一个筛选项，用户就只能看着
    // 「全部厂商」里的数字猜是谁贡献的，也没法只清理这一家。
    for (const row of overview?.byTool ?? []) {
      if (!row.deleted) continue;
      if (base.some((item) => item.value === row.toolId)) continue;
      base.push({
        value: row.toolId,
        label: `${getToolBrandMeta(row.toolId).name} · ${t("usage.deletedBadge")}`,
      });
    }
    return base;
  }, [apiProviders, overview?.byTool, t]);

  // Agent 筛选项：从网关已配置的绑定动态生成，
  // 而不是硬编码一份英文 ID 列表——新增 Agent 时筛选器不会漏。
  const agentOptions = useMemo(() => {
    const seen = new Set<string>();
    const items: { value: string; label: string; icon?: React.ReactNode }[] = [
      {
        value: "all",
        label: t("usage.allAgents"),
        icon: <Bot className="h-3.5 w-3.5 text-zinc-400" aria-hidden="true" />,
      },
    ];
    for (const binding of agentBindings) {
      if (seen.has(binding.agentId)) continue;
      seen.add(binding.agentId);
      items.push({
        value: binding.agentId,
        label: getAgentDisplayName(binding.agentId, binding.name),
      });
    }
    return items;
  }, [agentBindings, t]);

  const hasActiveFilter =
    agentFilter !== "all" || poolFilter !== "all" || toolFilter !== "all";

  const resetFilters = useCallback(() => {
    setAgentFilter("all");
    setPoolFilter("all");
    setToolFilter("all");
  }, []);

  /** 清理弹窗要如实说明"这次会按哪些筛选切片清理"，否则用户以为清的是全部。 */
  const purgeScopedLabels = useMemo(() => {
    const items: string[] = [];
    if (toolFilter !== "all") {
      items.push(toolOptions.find((o) => o.value === toolFilter)?.label ?? toolFilter);
    }
    if (agentFilter !== "all") {
      items.push(getAgentDisplayName(agentFilter, agentFilter));
    }
    if (poolFilter !== "all") {
      items.push(localizeBackendError(pools.find((p) => p.id === poolFilter)?.name ?? poolFilter));
    }
    return items;
  }, [agentFilter, poolFilter, pools, toolFilter, toolOptions]);

  // 非 Tauri 运行时（浏览器预览）不显示数据面板，给明确说明而不是空壳
  if (!isTauriRuntime) {
    return (
      <div className="surface-card p-4">
        <EmptyState
          icon={<Layers className="h-4 w-4" aria-hidden="true" />}
          title={t("usage.runtimeUnavailableTitle")}
          description={t("usage.runtimeUnavailableDesc")}
        />
      </div>
    );
  }

  return (
    <div ref={rootRef} className="space-y-4" aria-busy={loading}>
      {/* 筛选工具条 */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <SegmentedControl
            ariaLabel={t("usage.ariaRange")}
            value={String(days)}
            onChange={(val) => setDays(Number(val) as 1 | 7 | 30)}
            options={[
              { value: "1", label: t("usage.rangeToday") },
              { value: "7", label: t("usage.range7d") },
              { value: "30", label: t("usage.range30d") },
            ]}
          />
          <SelectMenu
            ariaLabel={t("usage.ariaAgent")}
            value={agentFilter}
            onChange={(v) => setAgentFilter(v as "all" | TargetAgentId)}
            options={agentOptions}
          />
          <SelectMenu
            ariaLabel={t("usage.ariaPool")}
            value={poolFilter}
            onChange={setPoolFilter}
            options={[
              { value: "all", label: t("usage.allPools") },
              ...pools.map((p) => ({ value: p.id, label: localizeBackendError(p.name) })),
            ]}
          />
          <SelectMenu
            ariaLabel={t("usage.ariaTool")}
            value={toolFilter}
            onChange={setToolFilter}
            options={toolOptions}
          />
          {hasActiveFilter && (
            <button
              type="button"
              onClick={resetFilters}
              className="btn btn-sm btn-ghost h-8 whitespace-nowrap px-2 text-zinc-500"
            >
              {t("common.reset")}
            </button>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            disabled={!isTauriRuntime}
            onClick={() => void handleOpenPricing()}
            className="btn btn-sm btn-secondary inline-flex items-center gap-1.5"
          >
            <SlidersHorizontal className="h-3.5 w-3.5" aria-hidden="true" />
            {t("usage.pricingBtn")}
          </button>
          <button
            type="button"
            disabled={!isTauriRuntime || !overview || overview.kpi.totalRequests === 0}
            onClick={() => void handleExportCsv()}
            className="btn btn-sm btn-secondary inline-flex items-center gap-1.5"
          >
            <Download className="h-3.5 w-3.5" aria-hidden="true" />
            {t("usage.exportCsvBtn")}
          </button>
          {/* 清理入口收在「更多」里：它是维护动作，不该和日常的「单价 / 导出」抢同一级视觉权重，
              但必须存在——此前账本没有任何删除通道，用户只能删库。 */}
          <OverflowMenu
            label={t("usage.moreActions")}
            display="icon"
            items={[
              {
                label: t("usage.purgeBtn"),
                icon: Trash2,
                danger: true,
                onSelect: () => setPurgeOpen(true),
              },
            ]}
          />
          {/* 这里刻意不再放「刷新」：路由观测页顶栏已经有一个刷新按钮，
              它同时会刷新工作区快照与用量统计（refreshToken）。
              同屏两个含义相近的刷新按钮只会让人犹豫点哪个。 */}
        </div>
      </div>

      {/* KPI 卡片：首次取数用骨架屏，避免「0 / 100%」被误读成真实结论 */}
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-4">
        {initialLoading ? (
          <>
            {[0, 1, 2, 3].map((i) => (
              <div key={i} className="stat-card" aria-hidden="true">
                <Skeleton className="h-3 w-24" rounded="rounded-full" />
                <Skeleton className="h-6 w-20" />
                <Skeleton className="h-2.5 w-32" rounded="rounded-full" />
              </div>
            ))}
          </>
        ) : (
          <>
            <StatCard
              label={t("usage.kpiTotalTokens")}
              icon={<Sparkles className="h-3.5 w-3.5 text-viz-input" aria-hidden="true" />}
              display={formatCompact((kpi?.totalTokens ?? 0) + (kpi?.estimatedTokens ?? 0))}
              badge={
                kpi && Object.keys(kpi.estimatedApiCosts).length > 0 ? (
                  <span className="badge badge-info">
                    {Object.entries(kpi.estimatedApiCosts)
                      .map(([cur, amt]) => `${cur} ${amt.toFixed(4)}`)
                      .join(" / ")}
                  </span>
                ) : null
              }
              hint={
                <>
                  {t("usage.kpiTokensBreakdown", {
                    input: formatCompact(kpi?.inputTokens ?? 0),
                    cacheRead:
                      cacheEligibleCount > 0
                        ? formatCompact(kpi?.cacheReadTokens ?? 0)
                        : "—",
                    output: formatCompact(kpi?.outputTokens ?? 0),
                  })}
                  {(kpi?.reasoningTokens ?? 0) > 0 &&
                    ` · ${t("usage.kpiReasoningSub", { reasoning: formatCompact(kpi?.reasoningTokens ?? 0) })}`}
                  {(kpi?.estimatedTokens ?? 0) > 0 &&
                    ` · ${t("usage.kpiEstimatedSub", { estimated: formatCompact(kpi?.estimatedTokens ?? 0) })}`}
                </>
              }
            />

            <StatCard
              label={t("usage.kpiCacheHit")}
              icon={<Activity className="h-3.5 w-3.5 text-viz-cache" aria-hidden="true" />}
              display={
                cacheEligibleCount > 0 ? `${kpi?.cacheHitRatePct ?? 0}%` : "—"
              }
              hint={
                cacheEligibleCount > 0
                  ? [
                      t("usage.kpiCoverage", {
                        pct: kpi?.measuredCoveragePct ?? 0,
                        measured: formatNumber(kpi?.measuredCount ?? 0),
                        total: formatNumber(kpi?.totalRequests ?? 0),
                      }),
                      cacheExcludedHint,
                    ]
                      .filter(Boolean)
                      .join(" · ")
                  : cacheExcludedHint
                    ? cacheExcludedHint
                    : (kpi?.measuredCount ?? 0) > 0
                      ? t("usage.kpiCacheUnavailable")
                      : t("usage.kpiCoverageNone")
              }
              badge={
                cacheState === "low" ||
                cacheState === "zero-reported" ||
                cacheState === "excluded" ? (
                  <Tooltip
                    content={
                      cacheState === "low"
                        ? t("usage.kpiLowCacheHint")
                        : cacheState === "excluded"
                          ? (cacheExcludedHint ?? t("usage.kpiCacheUnavailable"))
                          : t("usage.kpiCacheZeroReported")
                    }
                    side="top"
                    wrap
                  >
                    <span
                      tabIndex={0}
                      role="img"
                      aria-label={
                        cacheState === "low"
                          ? t("usage.kpiLowCacheHint")
                          : cacheState === "excluded"
                            ? (cacheExcludedHint ?? t("usage.kpiCacheUnavailable"))
                            : t("usage.kpiCacheZeroReported")
                      }
                      className={`inline-flex h-5 w-5 items-center justify-center rounded-full transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-brand-400 ${
                        cacheState === "low"
                          ? "text-amber-600 hover:bg-amber-500/10 dark:text-amber-300"
                          : "text-zinc-400 hover:bg-zinc-500/10 dark:text-zinc-500"
                      }`}
                    >
                      {cacheState === "low" ? (
                        <AlertTriangle className="h-3.5 w-3.5" aria-hidden="true" />
                      ) : (
                        <Info className="h-3.5 w-3.5" aria-hidden="true" />
                      )}
                    </span>
                  </Tooltip>
                ) : null
              }
            />

            <StatCard
              label={t("usage.kpiLatency")}
              icon={<Gauge className="h-3.5 w-3.5 text-viz-output" aria-hidden="true" />}
              display={formatDurationMs(kpi?.avgTtftMs ?? 0)}
              hint={
                <>
                  {t("usage.kpiLatencySub", {
                    tps:
                      (kpi?.avgOutputTps ?? 0) > 0
                        ? `${formatNumber(kpi?.avgOutputTps ?? 0)} tok/s`
                        : "—",
                  })}
                </>
              }
            >
              {(kpi?.p95TtftMs ?? 0) > 0 && (
                <span className="inline-flex items-center gap-1 text-zinc-400">
                  <Tooltip
                    content={t("usage.kpiSlowTooltip", { slow: formatDurationMs(kpi?.p95TtftMs ?? 0) })}
                    side="bottom"
                  >
                    <span
                      tabIndex={0}
                      className="inline-flex items-center gap-1 rounded underline decoration-dotted underline-offset-2 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-brand-400"
                    >
                      {t("usage.kpiP95Label", { slow: formatDurationMs(kpi?.p95TtftMs ?? 0) })}
                    </span>
                  </Tooltip>
                </span>
              )}
            </StatCard>

            <StatCard
              label={t("usage.kpiStability")}
              icon={<ShieldCheck className="h-3.5 w-3.5 text-brand-500" aria-hidden="true" />}
              display={successRateText ?? "—"}
              hint={t("usage.kpiStabilitySub", {
                succ: formatNumber(Math.max(0, (kpi?.successCount ?? 0) - (kpi?.failoverCount ?? 0))),
                failover: formatNumber(kpi?.failoverCount ?? 0),
                failed: formatNumber(kpi?.failedCount ?? 0),
              })}
              hintTone={
                successRate !== null && successRate < 95
                  ? "danger"
                  : successRate !== null && successRate < 100
                    ? "warn"
                    : "neutral"
              }
            />
          </>
        )}
      </div>

      {/* 趋势图 */}
      <div className="surface-card p-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="card-title">{t("usage.trendTitle")}</h3>
          <div className="flex flex-wrap items-center gap-3 text-[11px] text-zinc-500 dark:text-zinc-400">
            <span className="inline-flex items-center gap-1">
              <span className="h-2 w-2 rounded-xs bg-viz-input" />
              {t("usage.legendInput")}
            </span>
            <span className="inline-flex items-center gap-1">
              <span className="h-2 w-2 rounded-xs bg-viz-cache" />
              {t("usage.legendCacheRead")}
            </span>
            <span className="inline-flex items-center gap-1">
              <span className="h-2 w-2 rounded-xs bg-viz-output" />
              {t("usage.legendOutput")}
            </span>
            {trend.some((b) => b.estimatedTokens > 0) && (
              <span className="inline-flex items-center gap-1">
                <span className="h-2 w-2 rounded-xs bg-viz-estimated" />
                {t("usage.legendEstimated")}
              </span>
            )}
          </div>
        </div>

        {initialLoading ? (
          <div className="mt-3">
            <Skeleton className="h-[168px] w-full" rounded="rounded-card" />
          </div>
        ) : trend.length === 0 ? (
          <EmptyState
            icon={<Sparkles className="h-4 w-4" aria-hidden="true" />}
            title={t("usage.emptyData")}
            description={hasActiveFilter ? t("usage.emptyFilteredDesc") : t("usage.emptyDesc")}
            action={
              hasActiveFilter ? (
                <button type="button" onClick={resetFilters} className="btn btn-xs btn-secondary">
                  {t("common.reset")}
                </button>
              ) : null
            }
          />
        ) : (
          <UsageTrendChart buckets={trend} />
        )}
      </div>

      {/* 四维归因排行 */}
      <div className="surface-card p-4">
        <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
          <SegmentedControl
            ariaLabel={t("usage.ariaDimension")}
            value={dimTab}
            onChange={(v) => setDimTab(v as DimensionTab)}
            options={[
              { value: "account", label: t("usage.dimAccount") },
              { value: "pool", label: t("usage.dimPool") },
              { value: "agent", label: t("usage.dimAgent") },
              { value: "model", label: t("usage.dimModel") },
              { value: "tool", label: t("usage.dimTool") },
            ]}
          />
          {!initialLoading && activeRows.length > 0 && (
            <span className="text-[11px] tabular-nums text-zinc-400">
              {t("usage.rowCount", { count: activeRows.length })}
            </span>
          )}
        </div>

        {initialLoading ? (
          <div className="space-y-2" aria-hidden="true">
            {[0, 1, 2, 3, 4].map((i) => (
              <Skeleton key={i} className="h-8 w-full" rounded="rounded-inner" />
            ))}
          </div>
        ) : loadError ? (
          <EmptyState
            icon={<AlertTriangle className="h-4 w-4" aria-hidden="true" />}
            title={t("usage.loadFailedTitle")}
            description={loadError}
            action={
              <button
                type="button"
                onClick={() => void fetchOverview()}
                className="btn btn-xs btn-secondary"
              >
                {t("common.retry")}
              </button>
            }
          />
        ) : activeRows.length === 0 ? (
          <EmptyState
            icon={<Layers className="h-4 w-4" aria-hidden="true" />}
            title={t("usage.emptyRowsTitle")}
            description={hasActiveFilter ? t("usage.emptyFilteredDesc") : t("usage.emptyDesc")}
            action={
              hasActiveFilter ? (
                <button type="button" onClick={resetFilters} className="btn btn-xs btn-secondary">
                  {t("common.reset")}
                </button>
              ) : null
            }
          />
        ) : (
          <UsageBreakdownTable rows={activeRows} maxTokens={maxRowTokens} />
        )}
      </div>

      {/* 轻量 API 参考单价弹窗 */}
      <Modal
        open={pricingOpen}
        onClose={() => (savingPricing ? undefined : setPricingOpen(false))}
        labelledBy="api-pricing-modal-title"
        disableClose={savingPricing}
        flush
        maxWidthClass="max-w-lg"
      >
        <ModalHeader
          id="api-pricing-modal-title"
          title={t("usage.pricingTitle")}
          description={t("usage.pricingDesc")}
          icon={<SlidersHorizontal className="h-4 w-4" aria-hidden="true" />}
          iconTone="brand"
          onClose={() => setPricingOpen(false)}
          closeDisabled={savingPricing}
          closeLabel={t("common.close")}
        />

        <ModalBody className="space-y-3">
          {apiOptions.length === 0 ? (
            <EmptyState
              icon={<SlidersHorizontal className="h-4 w-4" aria-hidden="true" />}
              title={t("usage.pricingEmpty")}
            />
          ) : (
            <>
              {currentOptions.length > 0 && (
                <div className="space-y-2">
                  <div className="text-[11px] font-medium text-zinc-500 dark:text-zinc-400">
                    {t("usage.pricingCurrentGroup", { count: currentOptions.length })}
                  </div>
                  {currentOptions.map((option) => (
                    <ApiPricingRow
                      key={option.model}
                      model={option.model}
                      entry={pricingEntryFor(option)}
                      live={option.live}
                      lastSeen={option.lastSeen}
                      onChange={(next) =>
                        setPricingDraft((prev) => ({ ...prev, [option.model]: next }))
                      }
                      onRemove={() => setPricingRemoveTarget(option.model)}
                    />
                  ))}
                </div>
              )}

              {/* 已删除厂商 / 从未被调用过的模型：默认折叠。
                  它们不是"当前可配置的模型"，但保留在账本里的历史仍值得可查可删。 */}
              {historyOptions.length > 0 && (
                <div className="space-y-2">
                  <button
                    type="button"
                    onClick={() => setHistoryExpanded((v) => !v)}
                    aria-expanded={historyExpanded}
                    className="flex w-full items-center gap-1 rounded-control px-1 py-1 text-left text-[11px] font-medium text-zinc-500 transition hover:text-zinc-700 dark:text-zinc-400 dark:hover:text-zinc-200"
                  >
                    <ChevronRight
                      className={`h-3.5 w-3.5 transition-transform duration-150 ${
                        historyExpanded ? "rotate-90" : ""
                      }`}
                      aria-hidden="true"
                    />
                    {t("usage.pricingHistoryGroup", { count: historyOptions.length })}
                  </button>
                  {historyExpanded &&
                    historyOptions.map((option) => (
                      <ApiPricingRow
                        key={option.model}
                        model={option.model}
                        entry={pricingEntryFor(option)}
                        live={option.live}
                        lastSeen={option.lastSeen}
                        onChange={(next) =>
                          setPricingDraft((prev) => ({ ...prev, [option.model]: next }))
                        }
                        onRemove={() => setPricingRemoveTarget(option.model)}
                      />
                    ))}
                </div>
              )}
            </>
          )}
        </ModalBody>

        <ModalFooter>
          <button
            type="button"
            disabled={savingPricing}
            onClick={() => setPricingOpen(false)}
            className="btn btn-md btn-secondary"
          >
            {t("common.cancel")}
          </button>
          <button
            type="button"
            disabled={savingPricing || !pricingLoaded}
            onClick={() => void handleSavePricing()}
            className="btn btn-md btn-primary"
          >
            {savingPricing ? t("common.saving") : t("common.save")}
          </button>
        </ModalFooter>
      </Modal>

      {/* 移除一条参考单价：只影响本地配置，不动历史用量 */}
      <ConfirmDialog
        open={pricingRemoveTarget !== null}
        title={t("usage.pricingRemoveTitle")}
        description={t("usage.pricingRemoveDesc", { model: pricingRemoveTarget ?? "" })}
        confirmLabel={t("usage.pricingRemove")}
        danger
        onConfirm={() =>
          pricingRemoveTarget ? handleRemovePricing(pricingRemoveTarget) : Promise.resolve()
        }
        onCancel={() => setPricingRemoveTarget(null)}
      />

      {/* 清理观测数据 */}
      <Modal
        open={purgeOpen}
        onClose={() => (purgeBusy ? undefined : setPurgeOpen(false))}
        labelledBy="usage-purge-modal-title"
        disableClose={purgeBusy}
        flush
        tone="danger"
        maxWidthClass="max-w-lg"
      >
        <ModalHeader
          id="usage-purge-modal-title"
          title={t("usage.purgeTitle")}
          description={t("usage.purgeDesc")}
          icon={<Trash2 className="h-4 w-4" aria-hidden="true" />}
          iconTone="danger"
          onClose={() => setPurgeOpen(false)}
          closeDisabled={purgeBusy}
          closeLabel={t("common.close")}
        />

        <ModalBody className="space-y-3">
          <div>
            <div className="mb-1.5 text-[11px] font-medium text-zinc-500 dark:text-zinc-400">
              {t("usage.purgeRangeLabel")}
            </div>
            <SegmentedControl
              ariaLabel={t("usage.purgeRangeLabel")}
              value={purgeScope}
              onChange={(v) => setPurgeScope(v as UsagePurgeScope)}
              options={[
                { value: "today", label: t("usage.rangeToday") },
                { value: "last7", label: t("usage.range7d") },
                { value: "last30", label: t("usage.range30d") },
                { value: "all", label: t("usage.purgeRangeAll") },
              ]}
            />
          </div>

          {purgeScopedLabels.length > 0 && (
            <p className="rounded-card bg-amber-500/10 px-2.5 py-2 text-[11px] leading-relaxed text-amber-800 dark:text-amber-300">
              {t("usage.purgeScoped", { filters: purgeScopedLabels.join(" · ") })}
            </p>
          )}

          <label className="flex items-start gap-2 text-xs text-zinc-700 dark:text-zinc-300">
            <input
              type="checkbox"
              checked={purgeIncludeTraces}
              onChange={(e) => setPurgeIncludeTraces(e.target.checked)}
              className="mt-0.5 h-3.5 w-3.5 shrink-0"
            />
            <span>
              {t("usage.purgeIncludeTraces")}
              <span className="mt-0.5 block text-[11px] text-zinc-500 dark:text-zinc-400">
                {t("usage.purgeIncludeTracesHint")}
              </span>
            </span>
          </label>

          <label className="flex items-start gap-2 text-xs text-zinc-700 dark:text-zinc-300">
            <input
              type="checkbox"
              checked={purgeIncludePricing}
              onChange={(e) => setPurgeIncludePricing(e.target.checked)}
              className="mt-0.5 h-3.5 w-3.5 shrink-0"
            />
            <span>
              {t("usage.purgeIncludePricing")}
              <span className="mt-0.5 block text-[11px] text-zinc-500 dark:text-zinc-400">
                {t("usage.purgeIncludePricingHint")}
              </span>
            </span>
          </label>

          <p className="rounded-card tone-danger px-2.5 py-2 text-[11px] leading-relaxed">
            {t("usage.purgeIrreversible")}
          </p>
        </ModalBody>

        <ModalFooter
          className="flex-wrap"
          leading={
            <button
              type="button"
              disabled={purgeBusy}
              onClick={() => void handleExportCsv()}
              className="btn btn-sm btn-secondary gap-1.5"
            >
              <Download className="h-3.5 w-3.5" aria-hidden="true" />
              {t("usage.purgeExportFirst")}
            </button>
          }
        >
          <button
            type="button"
            disabled={purgeBusy}
            onClick={() => setPurgeOpen(false)}
            className="btn btn-md btn-secondary"
          >
            {t("common.cancel")}
          </button>
          <button
            type="button"
            disabled={purgeBusy}
            onClick={() => void handlePurge()}
            className="btn btn-md btn-danger gap-1.5"
          >
            <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
            {purgeBusy ? t("common.processing") : t("usage.purgeConfirm")}
          </button>
        </ModalFooter>
      </Modal>
    </div>
  );
}
