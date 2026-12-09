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
  estimatedCost?: number | null;
  costCurrency?: string | null;
}

export interface GatewayUsageOverview {
  days: number;
  kpi: UsageKpiSummary;
  trend: UsageTrendBucket[];
  byAccount: UsageBreakdownRow[];
  byPool: UsageBreakdownRow[];
  byAgent: UsageBreakdownRow[];
  byModel: UsageBreakdownRow[];
  apiModels: string[];
}
