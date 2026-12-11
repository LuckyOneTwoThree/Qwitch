// @vitest-environment jsdom
import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { UsageTrendChart } from "./UsageTrendChart";
import { UsageBreakdownTable } from "./UsageBreakdownTable";
import { computeSuccessRate, formatSuccessRate } from "./usageFormat";
import type { UsageTrendBucket, UsageBreakdownRow } from "../../types/usage";

/**
 * 用量图表与表格的纯逻辑测试。
 *
 * 图表的绘制是 SVG 属性计算（可测），这里锁住最容易回归的部分：
 * 堆叠柱的分段数量、以及「只有未计量请求」时不画 Token 柱。
 * 表格侧锁住估算值的 (+~N) 标注。
 *
 * useI18n 不依赖 Provider（内部用 useSyncExternalStore 读全局偏好），
 * 因此这两个组件可以直接渲染，无需搭 Provider 壳。
 */

afterEach(cleanup);

describe("UsageTrendChart", () => {
  it("为每个桶画出输入/缓存读/输出三段柱", () => {
    const buckets: UsageTrendBucket[] = [
      {
        label: "2026-12-01",
        requestCount: 10,
        failedCount: 0,
        inputTokens: 100,
        cacheReadTokens: 50,
        cacheWriteTokens: 0,
        outputTokens: 20,
        totalTokens: 170,
        estimatedTokens: 0,
      },
      {
        label: "2026-12-02",
        requestCount: 4,
        failedCount: 1,
        inputTokens: 40,
        cacheReadTokens: 10,
        cacheWriteTokens: 0,
        outputTokens: 8,
        totalTokens: 58,
        estimatedTokens: 30,
      },
    ];
    const { container } = render(<UsageTrendChart buckets={buckets} />);
    // 桶 1：3 段；桶 2：4 段（含估算）
    expect(container.querySelectorAll("[data-bar]")).toHaveLength(7);
  });

  it("有请求但零 Token 时不画 Token 柱（后端另有未计量标记兜底）", () => {
    const buckets: UsageTrendBucket[] = [
      {
        label: "2026-12-01",
        requestCount: 3,
        failedCount: 0,
        inputTokens: 0,
        cacheReadTokens: 0,
        cacheWriteTokens: 0,
        outputTokens: 0,
        totalTokens: 0,
        estimatedTokens: 0,
      },
    ];
    const { container } = render(<UsageTrendChart buckets={buckets} />);
    expect(container.querySelectorAll("[data-bar]")).toHaveLength(0);
  });

  it("空桶数组不崩溃", () => {
    const { container } = render(<UsageTrendChart buckets={[]} />);
    expect(container.querySelector("svg")).toBeTruthy();
  });
});

describe("UsageBreakdownTable", () => {
  it("估算值单独成行的数据带 (+~N) 标注", () => {
    const rows: UsageBreakdownRow[] = [
      {
        key: "acc-1",
        label: "账号 1",
        toolId: "trae_cn",
        deleted: false,
        isApiAsset: false,
        requestCount: 10,
        failoverCount: 0,
        failedCount: 0,
        measuredCount: 10,
        inputTokens: 100,
        outputTokens: 50,
        cacheReadTokens: 0,
        cacheWriteTokens: 0,
        reasoningTokens: 0,
        totalTokens: 150,
        estimatedTokens: 25,
        cacheHitRatePct: 0,
        avgTtftMs: 300,
        p95TtftMs: 500,
        avgOutputTps: 30,
        estimatedCosts: {},
      },
    ];
    const { container } = render(<UsageBreakdownTable rows={rows} maxTokens={100} />);
    expect(container.textContent).toContain("+~25");
  });
});

describe("成功率显示口径", () => {
  /**
   * 后端的 success_count 已包含「Failover 接管后成功」的请求
   * （success + failed = total，failover 是 success 的子集）。
   * 因此 success / total 就是最终成功率。
   *
   * 关键不变量：**Math.round 不能把失败抹掉**。
   * 真实数据里出现过 total=1049 / success=1044 / failed=5，
   * 成功率 99.52% 被四舍五入成 100%，5 条失败信号就此消失。
   *
   * 这里直接引用组件使用的同一个函数（usageFormat），
   * 而不是复制一份逻辑——复制的话，组件改了测试还会在原地通过。
   */
  it("没有请求时返回 null（未知），不是 100%", () => {
    expect(formatSuccessRate(0, 0)).toBeNull();
    expect(computeSuccessRate(0, 0)).toBeNull();
  });

  it("真实失败时保留一位小数，不显示 100%", () => {
    // 真机数据：1044 成功 / 5 失败 / 共 1049 次
    expect(formatSuccessRate(1044, 1049)).toBe("99.5%");
    expect(computeSuccessRate(1044, 1049)).toBeCloseTo(99.52, 2);
  });

  it("真正 100% 时正常显示 100%", () => {
    expect(formatSuccessRate(100, 100)).toBe("100%");
  });

  it("明显偏低时取整显示", () => {
    expect(formatSuccessRate(90, 100)).toBe("90%");
  });
});
