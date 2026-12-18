import { describe, expect, it } from "vitest";
import { cacheKpiState } from "./usageFormat";
import type { UsageKpiSummary } from "../../types/usage";

function kpi(overrides: Partial<UsageKpiSummary> = {}): UsageKpiSummary {
  return {
    totalRequests: 10,
    successCount: 10,
    failoverCount: 0,
    failedCount: 0,
    measuredCount: 10,
    measuredCoveragePct: 100,
    cacheEligibleCount: 10,
    inputTokens: 1000,
    outputTokens: 100,
    cacheReadTokens: 0,
    cacheWriteTokens: 0,
    reasoningTokens: 0,
    totalTokens: 1100,
    estimatedTokens: 0,
    cacheHitRatePct: 0,
    avgTtftMs: 100,
    p95TtftMs: 200,
    avgOutputTps: 50,
    estimatedApiCosts: {},
    ...overrides,
  };
}

describe("cacheKpiState", () => {
  it("没有可计量请求时返回 unavailable", () => {
    expect(cacheKpiState(undefined)).toBe("unavailable");
    expect(cacheKpiState(kpi({ cacheEligibleCount: 0, measuredCount: 0 }))).toBe("unavailable");
  });

  it("全部已计量请求都因上游不统计缓存被剔除时标记 excluded", () => {
    // Trae CN / WorkBuddy：cacheUnknownCount = measuredCount，eligible 为 0
    expect(
      cacheKpiState(
        kpi({
          cacheEligibleCount: 0,
          cacheUnknownCount: 10,
          cacheReadTokens: 0,
          cacheWriteTokens: 0,
          cacheHitRatePct: 0,
        })
      )
    ).toBe("excluded");
    // 只有部分请求被剔除时仍按剩余可统计请求判断
    expect(
      cacheKpiState(
        kpi({ cacheEligibleCount: 5, cacheUnknownCount: 5, cacheReadTokens: 800, cacheHitRatePct: 80 })
      )
    ).toBe("ok");
  });

  it("上游返回缓存分项但全为 0 时标记 zero-reported，不触发低命中告警", () => {
    // Trae CN / WorkBuddy hy4flash-free 实测：缓存字段恒为 0
    expect(
      cacheKpiState(kpi({ cacheReadTokens: 0, cacheWriteTokens: 0, cacheHitRatePct: 0 }))
    ).toBe("zero-reported");
  });

  it("出现过缓存读写且命中率偏低才标记 low", () => {
    expect(
      cacheKpiState(kpi({ cacheReadTokens: 100, cacheHitRatePct: 10 }))
    ).toBe("low");
    // 有缓存写入、尚无命中同样属于「缓存已启用但没命中」
    expect(
      cacheKpiState(kpi({ cacheReadTokens: 0, cacheWriteTokens: 500, cacheHitRatePct: 0 }))
    ).toBe("low");
  });

  it("样本不足 5 条时不触发 low 告警", () => {
    expect(
      cacheKpiState(
        kpi({ cacheEligibleCount: 3, measuredCount: 3, cacheReadTokens: 100, cacheHitRatePct: 5 })
      )
    ).toBe("ok");
  });

  it("缓存命中率正常时返回 ok", () => {
    expect(
      cacheKpiState(kpi({ cacheReadTokens: 800, cacheHitRatePct: 80 }))
    ).toBe("ok");
  });
});
