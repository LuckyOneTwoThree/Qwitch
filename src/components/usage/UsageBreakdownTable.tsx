import { useMemo, useState } from "react";
import { ArrowDown, ArrowUp, ChevronsUpDown } from "lucide-react";
import { useI18n } from "../../i18n";
import type { UsageBreakdownRow } from "../../types/usage";

/**
 * 四维归因排行表
 * ---------------------------------------------------------------------------
 * 此前是一张手写 <table>：
 *   - 无粘性表头（滚动后列名消失）
 *   - 无排序（后端已按 token 降序，但用户想按延迟/请求数看时无从下手）
 *   - 「请求 / 失败」挤在一格里：`12 / 3`，两个数含义不同却无标签
 *   - 行 hover 只有极浅底色，选中行不可辨
 *
 * 这里补齐：粘性表头 + 可排序列 + 请求/失败分列 + 行 hover/选中。
 * 数值列右对齐并统一等宽数字（.num + tabular-nums），便于纵向扫读。
 */

type SortKey = "name" | "requests" | "tokens" | "cacheHit" | "latency" | "cost";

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

/** 费用可能同时含多个币种；排序只看量级之和，展示时逐币种分行。 */
function costMagnitude(row: UsageBreakdownRow): number {
  return Object.values(row.estimatedCosts ?? {}).reduce((sum, v) => sum + v, 0);
}

export function UsageBreakdownTable({
  rows,
  maxTokens,
}: {
  rows: UsageBreakdownRow[];
  maxTokens: number;
}) {
  const { t, formatNumber } = useI18n();
  const [sortKey, setSortKey] = useState<SortKey>("tokens");
  const [sortDesc, setSortDesc] = useState(true);
  const [selectedKey, setSelectedKey] = useState<string | null>(null);

  const sorted = useMemo(() => {
    const arr = [...rows];
    const cmp = (a: UsageBreakdownRow, b: UsageBreakdownRow): number => {
      switch (sortKey) {
        case "name":
          return a.label.localeCompare(b.label);
        case "requests":
          return a.requestCount - b.requestCount;
        case "tokens":
          return (
            a.totalTokens + a.estimatedTokens - (b.totalTokens + b.estimatedTokens)
          );
        case "cacheHit":
          return a.cacheHitRatePct - b.cacheHitRatePct;
        case "latency":
          return a.avgTtftMs - b.avgTtftMs;
        case "cost":
          return costMagnitude(a) - costMagnitude(b);
        default:
          return 0;
      }
    };
    arr.sort((a, b) => (sortDesc ? -cmp(a, b) : cmp(a, b)));
    return arr;
  }, [rows, sortKey, sortDesc]);

  const toggleSort = (key: SortKey) => {
    if (key === sortKey) {
      setSortDesc((v) => !v);
      return;
    }
    setSortKey(key);
    // 名称列默认正序（找名字），其余默认降序（找最大的）
    setSortDesc(key !== "name");
  };

  const sortIcon = (key: SortKey) => {
    if (key !== sortKey) {
      return <ChevronsUpDown className="h-3 w-3 opacity-40" aria-hidden="true" />;
    }
    return sortDesc ? (
      <ArrowDown className="h-3 w-3" aria-hidden="true" />
    ) : (
      <ArrowUp className="h-3 w-3" aria-hidden="true" />
    );
  };

  const header = (key: SortKey, label: string, numeric = false) => (
    <th scope="col" className={numeric ? "text-right" : undefined}>
      <button
        type="button"
        onClick={() => toggleSort(key)}
        data-active={key === sortKey}
        className={`data-table-sort ${numeric ? "ml-auto" : ""}`}
        aria-label={`${label}${key === sortKey ? (sortDesc ? " ↓" : " ↑") : ""}`}
      >
        <span>{label}</span>
        {sortIcon(key)}
      </button>
    </th>
  );

  return (
    <div className="data-table-scroll max-h-[420px]">
      <table className="data-table">
        <thead>
          <tr>
            {header("name", t("usage.colName"))}
            {header("requests", t("usage.colRequests"), true)}
            {header("tokens", t("usage.colTokens"), true)}
            {header("cacheHit", t("usage.colCacheHit"), true)}
            {header("latency", t("usage.colLatency"), true)}
            {header("cost", t("usage.colCost"), true)}
          </tr>
        </thead>
        <tbody>
          {sorted.map((row) => {
            const effectiveTokens = row.totalTokens + row.estimatedTokens;
            const legacyOnly = row.totalTokens === 0 && row.estimatedTokens > 0;
            const barPct =
              effectiveTokens > 0
                ? Math.max(2, Math.round((effectiveTokens / maxTokens) * 100))
                : 0;
            const rowId = `${row.key}-${row.toolId}`;
            const isSelected = selectedKey === rowId;
            return (
              <tr
                key={rowId}
                onClick={() => setSelectedKey(isSelected ? null : rowId)}
                data-selected={isSelected ? "true" : undefined}
                className={`cursor-pointer ${
                  isSelected ? "bg-brand-500/[0.06] dark:bg-brand-400/[0.08]" : ""
                }`}
              >
                <td>
                  <div className="flex items-center gap-1.5 font-medium text-zinc-900 dark:text-zinc-100">
                    <span className="truncate max-w-[180px]">{row.label}</span>
                    {row.deleted && (
                      <span className="badge badge-neutral">{t("usage.deletedBadge")}</span>
                    )}
                  </div>
                  {row.toolId && (
                    <div className="font-mono text-[11px] text-zinc-400">{row.toolId}</div>
                  )}
                </td>
                <td className="num">
                  <span className="text-zinc-700 dark:text-zinc-300">
                    {formatNumber(row.requestCount)}
                  </span>
                  {row.failedCount > 0 && (
                    <span className="ml-1 text-rose-500">({formatNumber(row.failedCount)})</span>
                  )}
                </td>
                <td className="num">
                  <div className="flex items-center justify-end gap-2">
                    <div className="h-1.5 w-20 overflow-hidden rounded-full bg-zinc-200 dark:bg-zinc-800">
                      <div
                        className={`h-full rounded-full ${
                          legacyOnly ? "bg-viz-estimated" : "bg-viz-input"
                        }`}
                        style={{ width: `${barPct}%` }}
                      />
                    </div>
                    <span className="w-16 font-mono text-zinc-900 dark:text-zinc-100">
                      {legacyOnly ? `~${formatCompact(effectiveTokens)}` : formatCompact(effectiveTokens)}
                    </span>
                  </div>
                  {row.totalTokens > 0 && row.estimatedTokens > 0 && (
                    <div className="mt-0.5 text-[11px] text-zinc-400">
                      +~{formatCompact(row.estimatedTokens)}
                    </div>
                  )}
                </td>
                <td
                  className="num tabular-nums text-zinc-700 dark:text-zinc-300"
                  title={
                    (row.cacheEligibleCount ?? row.measuredCount) > 0
                      ? undefined
                      : (row.cacheUnknownCount ?? 0) > 0
                        ? t("usage.kpiCacheExcluded", {
                            count: formatNumber(row.cacheUnknownCount ?? 0),
                          })
                        : undefined
                  }
                >
                  {(row.cacheEligibleCount ?? row.measuredCount) > 0
                    ? `${row.cacheHitRatePct}%`
                    : "—"}
                </td>
                <td className="num tabular-nums text-zinc-600 dark:text-zinc-400">
                  {formatDurationMs(row.avgTtftMs)} /{" "}
                  {row.avgOutputTps > 0 ? `${formatNumber(row.avgOutputTps)} tok/s` : "—"}
                </td>
                <td className="num">
                  {Object.keys(row.estimatedCosts ?? {}).length > 0 ? (
                    <span className="inline-flex flex-wrap justify-end gap-1">
                      {Object.entries(row.estimatedCosts)
                        .sort(([a], [b]) => a.localeCompare(b))
                        .map(([currency, amount]) => (
                          <span key={currency} className="badge badge-info whitespace-nowrap">
                            {currency} {amount.toFixed(4)}
                          </span>
                        ))}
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
  );
}
