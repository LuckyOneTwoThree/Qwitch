// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { EmptyState } from "./EmptyState";
import { Skeleton, SkeletonText } from "./Skeleton";
import { StatCard } from "./StatCard";

/**
 * 本轮新增基元的测试。
 *
 * 重点不是「渲染不报错」，而是锁住三条语义约定：
 *   1. StatCard 的数值走 count-up 后必须落回真实值（不能停在中间值）
 *   2. EmptyState 必须把「为什么空」与「下一步」讲清楚
 *   3. Skeleton 是纯装饰，不该进入无障碍树
 */

afterEach(cleanup);

describe("StatCard", () => {
  it("数值渲染为真实值并带上单位说明", () => {
    render(
      <StatCard label="总 Token 消耗" value={12345} format={(n) => String(n)} hint="含推理 100" />
    );
    expect(screen.getByText("总 Token 消耗")).toBeTruthy();
    expect(screen.getByText("12345")).toBeTruthy();
    expect(screen.getByText("含推理 100")).toBeTruthy();
  });

  it("display 优先于 value（用于「—」这类非计量值）", () => {
    render(<StatCard label="网关稳定性" value={0} display="—" />);
    expect(screen.getByText("—")).toBeTruthy();
  });

  it("标记 data-stat-card 供 stagger 编排选择", () => {
    const { container } = render(<StatCard label="A" value={1} />);
    expect(container.querySelectorAll("[data-stat-card]")).toHaveLength(1);
  });

  it("hintTone=warn 时附加警示文字色类", () => {
    const { container } = render(<StatCard label="A" value={1} hint="偏低" hintTone="warn" />);
    const hint = container.querySelector(".stat-hint");
    // 警示文字色与 .badge-warn 走同一组色阶（amber-800），避免同一个「偏低」在不同页面是两种黄。
    expect(hint?.className).toContain("text-amber-800");
  });
});

describe("EmptyState", () => {
  it("渲染标题、说明与行动入口", () => {
    render(
      <EmptyState
        icon={<span data-testid="icon" />}
        title="暂无数据"
        description="网关还没有记录到请求"
        action={<button type="button">重置筛选</button>}
      />
    );
    expect(screen.getByText("暂无数据")).toBeTruthy();
    expect(screen.getByText("网关还没有记录到请求")).toBeTruthy();
    expect(screen.getByRole("button", { name: "重置筛选" })).toBeTruthy();
    expect(screen.getByTestId("icon")).toBeTruthy();
  });

  it("没有说明时不渲染空描述节点", () => {
    const { container } = render(<EmptyState title="暂无数据" />);
    expect(container.querySelector(".empty-state-desc")).toBeNull();
  });
});

describe("Skeleton", () => {
  it("是纯装饰，不进入无障碍树", () => {
    const { container } = render(<Skeleton className="h-4 w-20" />);
    const el = container.querySelector(".skeleton");
    expect(el).toBeTruthy();
    expect(el?.getAttribute("aria-hidden")).toBe("true");
  });

  it("SkeletonText 按行数渲染，且最后一行更短", () => {
    const { container } = render(<SkeletonText lines={3} />);
    const bars = container.querySelectorAll(".skeleton");
    expect(bars).toHaveLength(3);
    expect(bars[2].className).toContain("w-2/3");
  });
});
