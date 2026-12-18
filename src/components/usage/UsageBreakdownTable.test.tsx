// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { UsageBreakdownTable } from "./UsageBreakdownTable";
import type { UsageBreakdownRow } from "../../types/usage";

/**
 * 归因排行表的测试。
 *
 * 本轮给它补了排序能力，排序是唯一的新增交互，
 * 因此重点锁住「点表头切换升降序」与「请求/失败分列后仍能读懂」。
 */

afterEach(cleanup);

const ROWS: UsageBreakdownRow[] = [
  {
    key: "acc-a",
    label: "账号 A",
    toolId: "trae_cn",
    deleted: false,
    isApiAsset: false,
    requestCount: 30,
    failoverCount: 0,
    failedCount: 3,
    measuredCount: 30,
    inputTokens: 100,
    outputTokens: 50,
    cacheReadTokens: 20,
    cacheWriteTokens: 0,
    reasoningTokens: 0,
    totalTokens: 170,
    estimatedTokens: 0,
    cacheHitRatePct: 15,
    avgTtftMs: 400,
    p95TtftMs: 900,
    avgOutputTps: 42,
    estimatedCosts: {},
  },
  {
    key: "acc-b",
    label: "账号 B",
    toolId: "codex_desktop",
    deleted: false,
    isApiAsset: false,
    requestCount: 5,
    failoverCount: 0,
    failedCount: 0,
    measuredCount: 5,
    inputTokens: 400,
    outputTokens: 200,
    cacheReadTokens: 100,
    cacheWriteTokens: 0,
    reasoningTokens: 0,
    totalTokens: 700,
    estimatedTokens: 0,
    cacheHitRatePct: 60,
    avgTtftMs: 120,
    p95TtftMs: 300,
    avgOutputTps: 90,
    estimatedCosts: {},
  },
];

/**
 * 取首列的「名称」文本。
 *
 * 首列单元格里有两段内容：名称 span 与其下的 toolId 副行，
 * 直接读 textContent 会把两者拼在一起，因此单独取名称 span。
 */
function firstColumnValues(): string[] {
  const rows = screen.getAllByRole("row").slice(1);
  return rows.map((r) => {
    const cell = within(r).getAllByRole("cell")[0];
    const name = cell.querySelector("span.truncate");
    return name?.textContent?.trim() ?? "";
  });
}

describe("UsageBreakdownTable", () => {
  it("默认按 token 降序排列", () => {
    render(<UsageBreakdownTable rows={ROWS} maxTokens={700} />);
    expect(firstColumnValues()).toEqual(["账号 B", "账号 A"]);
  });

  it("表头提供可排序按钮并带方向提示", () => {
    render(<UsageBreakdownTable rows={ROWS} maxTokens={700} />);
    const sortButtons = screen.getAllByRole("button", { name: /名称|请求|Token|缓存命中|首字|计费/ });
    expect(sortButtons.length).toBeGreaterThan(0);
  });

  it("点击名称表头切换为按名称升序", () => {
    const { container } = render(<UsageBreakdownTable rows={ROWS} maxTokens={700} />);
    const nameHeader = container.querySelector<HTMLButtonElement>(
      '[data-active="false"][aria-label^="名称"]'
    );
    expect(nameHeader).toBeTruthy();
    // 用 fireEvent 而不是 .click()：原生 click 不在 act() 内，
    // React 的状态更新不会被立即 flush，断言会读到旧顺序。
    fireEvent.click(nameHeader!);
    expect(firstColumnValues()).toEqual(["账号 A", "账号 B"]);
  });

  it("请求与失败分列展示，失败数以括号附在请求数后", () => {
    render(<UsageBreakdownTable rows={ROWS} maxTokens={700} />);
    const rows = screen.getAllByRole("row").slice(1);
    // 默认按 token 降序，第一行是账号 B（无失败）
    expect(rows[0].textContent).toContain("5");
    expect(rows[1].textContent).toContain("(3)");
  });

  it("全部请求都未统计缓存时显示破折号并带剔除说明", () => {
    const uncounted: UsageBreakdownRow[] = [
      {
        ...ROWS[0],
        cacheEligibleCount: 0,
        cacheUnknownCount: 30,
        cacheHitRatePct: 0,
      },
    ];
    render(<UsageBreakdownTable rows={uncounted} maxTokens={700} />);
    const cells = screen.getAllByRole("cell");
    const cacheCell = cells.find((c) => c.textContent?.trim() === "—");
    expect(cacheCell).toBeTruthy();
    expect(cacheCell?.getAttribute("title")).toContain("30");
  });

  it("实测样本为 0 时缓存命中率显示破折号而非 0%", () => {
    const noMeasured: UsageBreakdownRow[] = [
      { ...ROWS[0], measuredCount: 0, cacheHitRatePct: 0 },
    ];
    render(<UsageBreakdownTable rows={noMeasured} maxTokens={700} />);
    const cells = screen.getAllByRole("cell");
    const cacheCell = cells.find((c) => c.textContent?.trim() === "—");
    expect(cacheCell).toBeTruthy();
  });
});
