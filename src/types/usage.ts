export type UsageSource = "measured" | "estimated" | "unmeasured";

export interface ApiModelPriceEntry {
  inputPer1m: number;
  outputPer1m: number;
  cacheReadPer1m?: number | null;
  currency: string;
}

export interface UsageKpiSummary {
  totalRequests: number;
  successCount: number;
  failoverCount: number;
  failedCount: number;
  measuredCount: number;
  measuredCoveragePct: number;
  /** 上游实际返回缓存分项的请求数；缺失时回退 measuredCount 兼容旧数据 */
  cacheEligibleCount?: number;
  /** 上游不统计提示缓存、已从命中率分母中剔除的请求数 */
  cacheUnknownCount?: number;
  /** 上述被剔除请求占用的输入 token 数 */
  cacheUnknownTokens?: number;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  reasoningTokens: number;
  totalTokens: number;
  estimatedTokens: number;
  cacheHitRatePct: number;
  avgTtftMs: number;
  p95TtftMs: number;
  avgOutputTps: number;
  estimatedApiCosts: Record<string, number>;
}

export interface UsageTrendBucket {
  label: string;
  requestCount: number;
  failedCount: number;
  inputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  outputTokens: number;
  totalTokens: number;
  estimatedTokens: number;
}

export interface UsageBreakdownRow {
  key: string;
  label: string;
  toolId: string;
  deleted: boolean;
  isApiAsset: boolean;
  requestCount: number;
  failoverCount: number;
  failedCount: number;
  measuredCount: number;
  cacheEligibleCount?: number;
  cacheUnknownCount?: number;
  cacheUnknownTokens?: number;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  reasoningTokens: number;
  totalTokens: number;
  estimatedTokens: number;
  cacheHitRatePct: number;
  avgTtftMs: number;
  p95TtftMs: number;
  avgOutputTps: number;
  /** 费用按币种分桶：`{ USD: 1.2, CNY: 8.9 }`。绝不跨币种相加。 */
  estimatedCosts: Record<string, number>;
}

/** 「API 参考单价」弹窗的一条模型条目。 */
export interface ApiModelOption {
  model: string;
  /** 仍被某个存活的 `api_*` 厂商提供 */
  live: boolean;
  /** 当前时间窗内是否有调用 */
  inWindow: boolean;
  /** 最近一次调用日期（YYYY-MM-DD）；只在单价配置里、从未调用时为空串 */
  lastSeen: string;
  price?: ApiModelPriceEntry | null;
}

export interface GatewayUsageOverview {
  days: number;
  kpi: UsageKpiSummary;
  trend: UsageTrendBucket[];
  byAccount: UsageBreakdownRow[];
  byPool: UsageBreakdownRow[];
  byAgent: UsageBreakdownRow[];
  byModel: UsageBreakdownRow[];
  /** 按厂商归因；已删除的 api_* 厂商在这里显示 deleted 徽标 */
  byTool: UsageBreakdownRow[];
  apiModelOptions: ApiModelOption[];
}

export type UsagePurgeScope = "today" | "last7" | "last30" | "all" | "range";

export interface UsagePurgeRequest {
  scope: UsagePurgeScope;
  fromDate?: string | null;
  toDate?: string | null;
  toolId?: string | null;
  agentId?: string | null;
  poolId?: string | null;
  model?: string | null;
  includeTraces: boolean;
  includePricing: boolean;
}

export interface UsagePurgeResult {
  deletedDailyRows: number;
  deletedTraceRows: number;
  deletedPricingEntries: number;
}
