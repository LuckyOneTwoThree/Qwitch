import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  Activity,
  AlertTriangle,
  Bot,
  Download,
  Gauge,
  Layers,
  ShieldCheck,
  SlidersHorizontal,
  Sparkles,
  X,
} from "lucide-react";
import { Modal } from "../ui/Modal";
import { SegmentedControl } from "../ui/SegmentedControl";
import { SelectMenu } from "../ui/SelectMenu";
import { StatCard } from "../ui/StatCard";
import { EmptyState } from "../ui/EmptyState";
import { Skeleton } from "../ui/Skeleton";
import { Tooltip } from "../ui/Tooltip";
import { useStaggerEntrance } from "../ui/gsap";
import { useFeedback, useOptionalQwitch } from "../../context/QwitchContext";
import { usePoolPrototype } from "../../context/usePoolPrototypeStore";
import { useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import { getAgentDisplayName, getToolBrandMeta, getToolDisplayOrder } from "../../domain/toolRegistry";
import type { AccountPool, TargetAgentId } from "../../types/pool";
import type {
  ApiModelPriceEntry,
  GatewayUsageOverview,
  UsageBreakdownRow,
} from "../../types/usage";
import { UsageTrendChart } from "./UsageTrendChart";
import { UsageBreakdownTable } from "./UsageBreakdownTable";
import { computeSuccessRate, formatSuccessRate } from "./usageFormat";

type DimensionTab = "account" | "pool" | "agent" | "model";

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
  const { t, formatNumber } = useI18n();
  const { showToast } = useFeedback();
  const qwitchCtx = useOptionalQwitch();
  const apiProviders = useMemo(() => qwitchCtx?.apiProviders ?? [], [qwitchCtx?.apiProviders]);
  const { agentBindings } = usePoolPrototype();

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
  const [savingPricing, setSavingPricing] = useState(false);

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
    setLoading(true);
    setLoadError(null);
    try {
      const data = await invoke<GatewayUsageOverview>("get_gateway_usage_overview_cmd", {
        days,
        agentId: agentFilter === "all" ? null : agentFilter,
        poolId: poolFilter === "all" ? null : poolFilter,
        toolId: toolFilter === "all" ? null : toolFilter,
      });
      setOverview(data);
    } catch (err) {
      setLoadError(localizeBackendError(String(err)));
      showToast(localizeBackendError(String(err)), "error");
    } finally {
      setLoading(false);
      setInitialLoading(false);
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
    } catch {
      setPricingDraft({});
    }
    setPricingOpen(true);
  };

  const handleSavePricing = async () => {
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
  const trend = useMemo(() => overview?.trend ?? [], [overview?.trend]);

  const activeRows: UsageBreakdownRow[] = useMemo(() => {
    if (!overview) return [];
    switch (dimTab) {
      case "pool":
        return overview.byPool;
      case "agent":
        return overview.byAgent;
      case "model":
        return overview.byModel;
      default:
        return overview.byAccount;
    }
  }, [dimTab, overview]);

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
    return base;
  }, [apiProviders, t]);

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
              ...pools.map((p) => ({ value: p.id, label: p.name })),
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
                    cacheRead: formatCompact(kpi?.cacheReadTokens ?? 0),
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
                (kpi?.measuredCount ?? 0) > 0 ? `${kpi?.cacheHitRatePct ?? 0}%` : "—"
              }
              hint={
                (kpi?.measuredCount ?? 0) > 0
                  ? t("usage.kpiCoverage", {
                      pct: kpi?.measuredCoveragePct ?? 0,
                      measured: formatNumber(kpi?.measuredCount ?? 0),
                      total: formatNumber(kpi?.totalRequests ?? 0),
                    })
                  : t("usage.kpiCoverageNone")
              }
              hintTone={
                kpi && kpi.measuredCount >= 5 && kpi.cacheHitRatePct < 20 ? "warn" : "neutral"
              }
            >
              {kpi && kpi.measuredCount >= 5 && kpi.cacheHitRatePct < 20 && (
                <span className="inline-flex items-center gap-1 text-amber-800 dark:text-amber-300">
                  <AlertTriangle className="h-3 w-3 shrink-0" aria-hidden="true" />
                  <span>{t("usage.kpiLowCacheHint")}</span>
                </span>
              )}
            </StatCard>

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
        maxWidthClass="max-w-lg"
      >
        <div className="flex items-start justify-between gap-3">
          <div>
            <h2 id="api-pricing-modal-title" className="section-title">
              {t("usage.pricingTitle")}
            </h2>
            <p className="mt-0.5 text-[11px] leading-relaxed text-zinc-500 dark:text-zinc-400">
              {t("usage.pricingDesc")}
            </p>
          </div>
          <button
            type="button"
            disabled={savingPricing}
            onClick={() => setPricingOpen(false)}
            className="btn btn-icon btn-ghost -mr-1 -mt-1"
            aria-label={t("common.close")}
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="mt-4 max-h-72 space-y-3 overflow-y-auto pr-1">
          {(overview?.apiModels ?? []).length === 0 ? (
            <EmptyState
              icon={<SlidersHorizontal className="h-4 w-4" aria-hidden="true" />}
              title={t("usage.pricingEmpty")}
            />
          ) : (
            (overview?.apiModels ?? []).map((modelId) => {
              const entry = pricingDraft[modelId] ?? {
                inputPer1m: 0,
                outputPer1m: 0,
                cacheReadPer1m: null,
                currency: "USD",
              };
              return (
                <div
                  key={modelId}
                  className="rounded-card border border-zinc-200 p-3 text-xs dark:border-zinc-700"
                >
                  <div className="mb-2 font-mono font-semibold text-zinc-800 dark:text-zinc-200">
                    {modelId}
                  </div>
                  <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                    <label className="block">
                      <span className="text-[11px] text-zinc-500">{t("usage.pricingInput")}</span>
                      <input
                        type="number"
                        step="0.01"
                        min="0"
                        value={entry.inputPer1m || ""}
                        onChange={(e) =>
                          setPricingDraft((prev) => ({
                            ...prev,
                            [modelId]: { ...entry, inputPer1m: Number(e.target.value) || 0 },
                          }))
                        }
                        className="field-input mt-1 w-full"
                      />
                    </label>
                    <label className="block">
                      <span className="text-[11px] text-zinc-500">{t("usage.pricingOutput")}</span>
                      <input
                        type="number"
                        step="0.01"
                        min="0"
                        value={entry.outputPer1m || ""}
                        onChange={(e) =>
                          setPricingDraft((prev) => ({
                            ...prev,
                            [modelId]: { ...entry, outputPer1m: Number(e.target.value) || 0 },
                          }))
                        }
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
                        onChange={(e) =>
                          setPricingDraft((prev) => ({
                            ...prev,
                            [modelId]: {
                              ...entry,
                              cacheReadPer1m: e.target.value ? Number(e.target.value) : null,
                            },
                          }))
                        }
                        className="field-input mt-1 w-full"
                      />
                    </label>
                    <label className="block">
                      <span className="text-[11px] text-zinc-500">{t("usage.pricingCurrency")}</span>
                      <select
                        value={entry.currency || "USD"}
                        onChange={(e) =>
                          setPricingDraft((prev) => ({
                            ...prev,
                            [modelId]: { ...entry, currency: e.target.value },
                          }))
                        }
                        className="field-input mt-1 w-full"
                      >
                        <option value="USD">USD</option>
                        <option value="CNY">CNY</option>
                      </select>
                    </label>
                  </div>
                </div>
              );
            })
          )}
        </div>

        <div className="mt-4 flex justify-end gap-2">
          <button
            type="button"
            disabled={savingPricing}
            onClick={() => setPricingOpen(false)}
            className="btn btn-sm btn-secondary"
          >
            {t("common.cancel")}
          </button>
          <button
            type="button"
            disabled={savingPricing}
            onClick={() => void handleSavePricing()}
            className="btn btn-sm btn-primary"
          >
            {savingPricing ? t("common.saving") : t("common.save")}
          </button>
        </div>
      </Modal>
    </div>
  );
}
