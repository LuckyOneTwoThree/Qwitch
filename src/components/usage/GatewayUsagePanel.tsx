import { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  Activity,
  AlertTriangle,
  Download,
  Gauge,
  RefreshCw,
  ShieldCheck,
  SlidersHorizontal,
  Sparkles,
  X,
} from "lucide-react";
import { Modal } from "../ui/Modal";
import { SegmentedControl } from "../ui/SegmentedControl";
import { SelectMenu } from "../ui/SelectMenu";
import { useFeedback, useOptionalQwitch } from "../../context/QwitchContext";
import { useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import { getToolBrandMeta, getToolDisplayOrder } from "../../domain/toolRegistry";
import type { AccountPool, TargetAgentId } from "../../types/pool";
import type {
  ApiModelPriceEntry,
  GatewayUsageOverview,
  UsageBreakdownRow,
} from "../../types/usage";

type DimensionTab = "account" | "pool" | "agent" | "model";

function formatCompact(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return String(n);
}

function formatDurationMs(ms: number): string {
  if (ms <= 0) return "—";
  if (ms >= 1000) return `${(ms / 1000).toFixed(1)}s`;
  return `${Math.round(ms)}ms`;
}

export function GatewayUsagePanel({
  pools,
  isTauriRuntime,
}: {
  pools: AccountPool[];
  isTauriRuntime: boolean;
}) {
  const { t, formatNumber } = useI18n();
  const { showToast } = useFeedback();
  const qwitchCtx = useOptionalQwitch();
  const apiProviders = useMemo(() => qwitchCtx?.apiProviders ?? [], [qwitchCtx?.apiProviders]);

  const [days, setDays] = useState<1 | 7 | 30>(7);
  const [agentFilter, setAgentFilter] = useState<"all" | TargetAgentId>("all");
  const [poolFilter, setPoolFilter] = useState<string>("all");
  const [toolFilter, setToolFilter] = useState<string>("all");
  const [dimTab, setDimTab] = useState<DimensionTab>("account");
  const [overview, setOverview] = useState<GatewayUsageOverview | null>(null);
  const [loading, setLoading] = useState(false);
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);

  const [pricingOpen, setPricingOpen] = useState(false);
  const [pricingDraft, setPricingDraft] = useState<Record<string, ApiModelPriceEntry>>({});
  const [savingPricing, setSavingPricing] = useState(false);

  const fetchOverview = useCallback(async () => {
    if (!isTauriRuntime) return;
    setLoading(true);
    try {
      const data = await invoke<GatewayUsageOverview>("get_gateway_usage_overview_cmd", {
        days,
        agentId: agentFilter === "all" ? null : agentFilter,
        poolId: poolFilter === "all" ? null : poolFilter,
        toolId: toolFilter === "all" ? null : toolFilter,
      });
      setOverview(data);
    } catch (err) {
      showToast(localizeBackendError(String(err)), "error");
    } finally {
      setLoading(false);
    }
  }, [agentFilter, days, isTauriRuntime, poolFilter, showToast, toolFilter]);

  useEffect(() => {
    void fetchOverview();
  }, [fetchOverview]);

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
  const maxTrendTokens = useMemo(
    () => Math.max(1, ...trend.map((b) => b.totalTokens + b.estimatedTokens)),
    [trend]
  );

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

  const successRate =
    kpi && kpi.totalRequests > 0
      ? Math.round((kpi.successCount / kpi.totalRequests) * 100)
      : 100;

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

  return (
    <div className="space-y-4">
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
            options={[
              { value: "all", label: t("usage.allAgents") },
              { value: "claude_desktop", label: "Claude Code" },
              { value: "codex_desktop", label: "Codex" },
              { value: "opencode", label: "OpenCode" },
              { value: "dsh", label: "DSH" },
              { value: "mimo", label: "MiMo" },
              { value: "zcode", label: "ZCode" },
            ]}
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
          <button
            type="button"
            disabled={loading || !isTauriRuntime}
            onClick={() => void fetchOverview()}
            className="btn btn-sm btn-secondary inline-flex items-center gap-1.5"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} aria-hidden="true" />
            {t("common.refresh")}
          </button>
        </div>
      </div>

      {/* 4 张 KPI 卡片 */}
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-4">
        <div className="surface-card p-4">
          <div className="flex items-center justify-between text-xs text-zinc-500 dark:text-zinc-400">
            <span>{t("usage.kpiTotalTokens")}</span>
            <Sparkles className="h-4 w-4 text-indigo-500" aria-hidden="true" />
          </div>
          <div className="mt-1.5 flex items-baseline justify-between gap-2">
            <span className="text-2xl font-semibold tabular-nums text-zinc-900 dark:text-zinc-100">
              {formatCompact((kpi?.totalTokens ?? 0) + (kpi?.estimatedTokens ?? 0))}
            </span>
            {kpi && Object.keys(kpi.estimatedApiCosts).length > 0 && (
              <span className="badge badge-info">
                {Object.entries(kpi.estimatedApiCosts)
                  .map(([cur, amt]) => `${cur} ${amt.toFixed(4)}`)
                  .join(" / ")}
              </span>
            )}
          </div>
          <p className="mt-1 text-[11px] text-zinc-500 dark:text-zinc-400">
            {t("usage.kpiTokensBreakdown", {
              input: formatCompact(kpi?.inputTokens ?? 0),
              cacheRead: formatCompact(kpi?.cacheReadTokens ?? 0),
              output: formatCompact(kpi?.outputTokens ?? 0),
            })}
            {(kpi?.reasoningTokens ?? 0) > 0 &&
              ` · ${t("usage.kpiReasoningSub", { reasoning: formatCompact(kpi?.reasoningTokens ?? 0) })}`}
            {(kpi?.estimatedTokens ?? 0) > 0 &&
              ` · ${t("usage.kpiEstimatedSub", { estimated: formatCompact(kpi?.estimatedTokens ?? 0) })}`}
          </p>
        </div>

        <div className="surface-card p-4">
          <div className="flex items-center justify-between text-xs text-zinc-500 dark:text-zinc-400">
            <span>{t("usage.kpiCacheHit")}</span>
            <Activity className="h-4 w-4 text-emerald-500" aria-hidden="true" />
          </div>
          <div className="mt-1.5 text-2xl font-semibold tabular-nums text-zinc-900 dark:text-zinc-100">
            {(kpi?.measuredCount ?? 0) > 0 ? `${kpi?.cacheHitRatePct ?? 0}%` : "—"}
          </div>
          <p className="mt-1 text-[11px] text-zinc-500 dark:text-zinc-400">
            {t("usage.kpiCoverage", {
              pct: kpi?.measuredCoveragePct ?? 0,
              measured: formatNumber(kpi?.measuredCount ?? 0),
              total: formatNumber(kpi?.totalRequests ?? 0),
            })}
          </p>
          {kpi && kpi.measuredCount >= 5 && kpi.cacheHitRatePct < 20 && (
            <p className="mt-1 flex items-center gap-1 text-[11px] text-amber-600 dark:text-amber-400">
              <AlertTriangle className="h-3 w-3 shrink-0" />
              <span>{t("usage.kpiLowCacheHint")}</span>
            </p>
          )}
        </div>

        <div className="surface-card p-4">
          <div className="flex items-center justify-between text-xs text-zinc-500 dark:text-zinc-400">
            <span>{t("usage.kpiLatency")}</span>
            <Gauge className="h-4 w-4 text-sky-500" aria-hidden="true" />
          </div>
          <div className="mt-1.5 text-2xl font-semibold tabular-nums text-zinc-900 dark:text-zinc-100">
            {formatDurationMs(kpi?.avgTtftMs ?? 0)}
          </div>
          <p
            className="mt-1 text-[11px] text-zinc-500 dark:text-zinc-400"
            title={
              (kpi?.p95TtftMs ?? 0) > 0
                ? t("usage.kpiSlowTooltip", { slow: formatDurationMs(kpi?.p95TtftMs ?? 0) })
                : undefined
            }
          >
            {t("usage.kpiLatencySub", {
              tps:
                (kpi?.avgOutputTps ?? 0) > 0
                  ? `${formatNumber(kpi?.avgOutputTps ?? 0)} tok/s`
                  : "—",
              slow: formatDurationMs(kpi?.p95TtftMs ?? 0),
            })}
          </p>
        </div>

        <div className="surface-card p-4">
          <div className="flex items-center justify-between text-xs text-zinc-500 dark:text-zinc-400">
            <span>{t("usage.kpiStability")}</span>
            <ShieldCheck className="h-4 w-4 text-teal-500" aria-hidden="true" />
          </div>
          <div className="mt-1.5 text-2xl font-semibold tabular-nums text-zinc-900 dark:text-zinc-100">
            {successRate}%
          </div>
          <p className="mt-1 text-[11px] text-zinc-500 dark:text-zinc-400">
            {t("usage.kpiStabilitySub", {
              succ: formatNumber(Math.max(0, (kpi?.successCount ?? 0) - (kpi?.failoverCount ?? 0))),
              failover: formatNumber(kpi?.failoverCount ?? 0),
              failed: formatNumber(kpi?.failedCount ?? 0),
            })}
          </p>
        </div>
      </div>

      {/* 原生 SVG 堆叠柱状趋势图 */}
      <div className="surface-card p-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="text-xs font-semibold text-zinc-800 dark:text-zinc-200">
            {t("usage.trendTitle")}
          </h3>
          <div className="flex items-center gap-3 text-[11px] text-zinc-500 dark:text-zinc-400">
            <span className="inline-flex items-center gap-1">
              <span className="h-2 w-2 rounded-xs bg-indigo-500" />
              {t("usage.legendInput")}
            </span>
            <span className="inline-flex items-center gap-1">
              <span className="h-2 w-2 rounded-xs bg-emerald-500" />
              {t("usage.legendCacheRead")}
            </span>
            <span className="inline-flex items-center gap-1">
              <span className="h-2 w-2 rounded-xs bg-amber-500" />
              {t("usage.legendOutput")}
            </span>
            {trend.some((b) => b.estimatedTokens > 0) && (
              <span className="inline-flex items-center gap-1">
                <span className="h-2 w-2 rounded-xs bg-slate-400/80 dark:bg-slate-500/80" />
                {t("usage.legendEstimated")}
              </span>
            )}
          </div>
        </div>

        {trend.length === 0 ? (
          <div className="py-10 text-center text-xs text-zinc-400">{t("usage.emptyData")}</div>
        ) : (
          <div className="relative mt-3">
            <svg viewBox="0 0 720 150" className="h-36 w-full overflow-visible">
              {trend.map((bucket, idx) => {
                const count = trend.length;
                const slotW = 720 / Math.max(1, count);
                const barW = Math.max(4, Math.min(26, slotW * 0.64));
                const x = idx * slotW + (slotW - barW) / 2;
                const chartH = 122;
                const scale = (v: number) => (v / maxTrendTokens) * chartH;

                const hIn = scale(bucket.inputTokens + bucket.cacheWriteTokens);
                const hCr = scale(bucket.cacheReadTokens);
                const hOut = scale(bucket.outputTokens);
                const hEst = scale(bucket.estimatedTokens);

                const yOut = chartH - hOut;
                const yCr = yOut - hCr;
                const yIn = yCr - hIn;
                const yEst = yIn - hEst;
                const hasOnlyUnmeasuredReqs =
                  bucket.requestCount > 0 && bucket.totalTokens + bucket.estimatedTokens === 0;

                return (
                  <g
                    key={bucket.label}
                    onMouseEnter={() => setHoverIdx(idx)}
                    onMouseLeave={() => setHoverIdx(null)}
                    className="cursor-pointer"
                  >
                    <rect x={idx * slotW} y={0} width={slotW} height={150} fill="transparent" />
                    {hEst > 0 && (
                      <rect
                        x={x}
                        y={yEst}
                        width={barW}
                        height={hEst}
                        rx={1.5}
                        className="fill-slate-400/75 dark:fill-slate-500/75"
                      />
                    )}
                    {hIn > 0 && (
                      <rect x={x} y={yIn} width={barW} height={hIn} rx={1.5} className="fill-indigo-500/90" />
                    )}
                    {hCr > 0 && (
                      <rect x={x} y={yCr} width={barW} height={hCr} rx={1.5} className="fill-emerald-500/90" />
                    )}
                    {hOut > 0 && (
                      <rect x={x} y={yOut} width={barW} height={hOut} rx={1.5} className="fill-amber-500/90" />
                    )}
                    {hasOnlyUnmeasuredReqs && (
                      <rect
                        x={x}
                        y={chartH - 2}
                        width={barW}
                        height={2}
                        rx={1}
                        className="fill-zinc-300 dark:fill-zinc-700"
                      />
                    )}
                    {(count <= 12 || idx % Math.ceil(count / 8) === 0 || idx === count - 1) && (
                      <text
                        x={x + barW / 2}
                        y={142}
                        textAnchor="middle"
                        className="fill-zinc-400 text-[9px] dark:fill-zinc-500"
                      >
                        {bucket.label.length > 5 ? bucket.label.slice(5) : bucket.label}
                      </text>
                    )}
                  </g>
                );
              })}
            </svg>
            {hoverIdx !== null && trend[hoverIdx] && (
              <div className="mt-1 flex flex-wrap items-center justify-between gap-2 rounded-lg border border-zinc-200 bg-zinc-50 px-3 py-1.5 text-[11px] text-zinc-700 dark:border-zinc-700 dark:bg-zinc-800/70 dark:text-zinc-200">
                <span className="font-medium">{trend[hoverIdx].label}</span>
                <span>
                  {formatCompact(trend[hoverIdx].totalTokens + trend[hoverIdx].estimatedTokens)} tok (
                  {trend[hoverIdx].requestCount} reqs) ·{" "}
                  {t("usage.legendInput")} {formatCompact(trend[hoverIdx].inputTokens)} ·{" "}
                  {t("usage.legendCacheRead")} {formatCompact(trend[hoverIdx].cacheReadTokens)} ·{" "}
                  {t("usage.legendOutput")} {formatCompact(trend[hoverIdx].outputTokens)}
                  {trend[hoverIdx].estimatedTokens > 0 &&
                    ` · ${t("usage.legendEstimated")} ${formatCompact(trend[hoverIdx].estimatedTokens)}`}
                </span>
              </div>
            )}
          </div>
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
        </div>

        {activeRows.length === 0 ? (
          <div className="py-8 text-center text-xs text-zinc-400">{t("usage.emptyData")}</div>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-left text-xs">
              <thead>
                <tr className="border-b border-zinc-200/80 text-[11px] text-zinc-500 dark:border-zinc-800 dark:text-zinc-400">
                  <th className="py-2 pr-3 font-medium">{t("usage.colName")}</th>
                  <th className="px-3 py-2 font-medium">{t("usage.colRequests")}</th>
                  <th className="px-3 py-2 font-medium">{t("usage.colTokens")}</th>
                  <th className="px-3 py-2 font-medium">{t("usage.colCacheHit")}</th>
                  <th className="px-3 py-2 font-medium">{t("usage.colLatency")}</th>
                  <th className="py-2 pl-3 text-right font-medium">{t("usage.colCost")}</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-zinc-100 dark:divide-zinc-800/70">
                {activeRows.map((row) => {
                  const effectiveTokens = row.totalTokens + row.estimatedTokens;
                  const legacyOnly = row.totalTokens === 0 && row.estimatedTokens > 0;
                  const barPct =
                    effectiveTokens > 0
                      ? Math.max(2, Math.round((effectiveTokens / maxRowTokens) * 100))
                      : 0;
                  return (
                    <tr key={`${row.key}-${row.toolId}`} className="hover:bg-zinc-50/70 dark:hover:bg-zinc-800/30">
                      <td className="py-2.5 pr-3">
                        <div className="flex items-center gap-1.5 font-medium text-zinc-900 dark:text-zinc-100">
                          <span className="truncate max-w-[180px]">{row.label}</span>
                          {row.deleted && (
                            <span className="badge badge-neutral">{t("usage.deletedBadge")}</span>
                          )}
                        </div>
                        {row.toolId && (
                          <div className="text-[11px] text-zinc-400">{row.toolId}</div>
                        )}
                      </td>
                      <td className="px-3 py-2.5 tabular-nums text-zinc-700 dark:text-zinc-300">
                        {formatNumber(row.requestCount)} /{" "}
                        <span className={row.failedCount > 0 ? "text-rose-500" : ""}>
                          {formatNumber(row.failedCount)}
                        </span>
                      </td>
                      <td className="px-3 py-2.5">
                        <div className="flex items-center gap-2">
                          <span className="w-16 font-mono tabular-nums text-zinc-900 dark:text-zinc-100">
                            {legacyOnly ? `~${formatCompact(effectiveTokens)}` : formatCompact(effectiveTokens)}
                          </span>
                          <div className="h-1.5 w-24 overflow-hidden rounded-full bg-zinc-200 dark:bg-zinc-800">
                            <div
                              className={`h-full rounded-full ${legacyOnly ? "bg-slate-400 dark:bg-slate-500" : "bg-indigo-500"}`}
                              style={{ width: `${barPct}%` }}
                            />
                          </div>
                          {row.totalTokens > 0 && row.estimatedTokens > 0 && (
                            <span className="text-[11px] text-zinc-400">
                              (+~{formatCompact(row.estimatedTokens)})
                            </span>
                          )}
                        </div>
                      </td>
                      <td className="px-3 py-2.5 tabular-nums text-zinc-700 dark:text-zinc-300">
                        {row.measuredCount > 0 ? `${row.cacheHitRatePct}%` : "—"}
                      </td>
                      <td
                        className="px-3 py-2.5 tabular-nums text-zinc-600 dark:text-zinc-400"
                        title={
                          row.p95TtftMs > 0
                            ? t("usage.kpiSlowTooltip", { slow: formatDurationMs(row.p95TtftMs) })
                            : undefined
                        }
                      >
                        {formatDurationMs(row.avgTtftMs)} /{" "}
                        {row.avgOutputTps > 0 ? `${formatNumber(row.avgOutputTps)} tok/s` : "—"}
                      </td>
                      <td className="py-2.5 pl-3 text-right">
                        {row.estimatedCost != null && row.costCurrency ? (
                          <span className="badge badge-info">
                            {row.costCurrency} {row.estimatedCost.toFixed(4)}
                          </span>
                        ) : row.isApiAsset ? (
                          <span className="text-[11px] text-zinc-400">-</span>
                        ) : (
                          <span className="badge badge-neutral">{t("usage.subscriptionQuotaTag")}</span>
                        )}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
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
            <h2 id="api-pricing-modal-title" className="text-base font-semibold text-zinc-900 dark:text-zinc-100">
              {t("usage.pricingTitle")}
            </h2>
            <p className="mt-0.5 text-xs text-zinc-500 dark:text-zinc-400">
              {t("usage.pricingDesc")}
            </p>
          </div>
          <button
            type="button"
            disabled={savingPricing}
            onClick={() => setPricingOpen(false)}
            className="rounded-lg p-1 text-zinc-400 hover:bg-zinc-100 hover:text-zinc-600 dark:hover:bg-zinc-800"
            aria-label={t("common.close")}
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="mt-4 max-h-72 space-y-3 overflow-y-auto pr-1">
          {(overview?.apiModels ?? []).length === 0 ? (
            <p className="py-6 text-center text-xs text-zinc-400">{t("usage.pricingEmpty")}</p>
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
                  className="rounded-xl border border-zinc-200 p-3 text-xs dark:border-zinc-700"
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
            {t("common.save")}
          </button>
        </div>
      </Modal>
    </div>
  );
}
