// @vitest-environment jsdom
import { createRef } from "react";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MOCK_ADAPTERS } from "../../data/mockStore";
import { selectScopedStats } from "../../domain/selectors";
import { getVisibleTools } from "../../domain/toolRegistry";
import type { AccountSummary } from "../../types/qwitch";

import { AccountsToolbar, type AccountsToolbarProps } from "./AccountsToolbar";

const account: AccountSummary = {
  id: "acc-1",
  toolId: "trae_cn",
  label: "Lucky",
  uidMasked: "4311****39",
  status: "active",
  isActiveOnClient: true,
  updatedAt: new Date().toISOString(),
};

function makeProps(over: Partial<AccountsToolbarProps> = {}): AccountsToolbarProps {
  const tools = getVisibleTools(MOCK_ADAPTERS);
  return {
    isInitializing: false,
    showFilterToolbar: true,
    sidebarTools: tools,
    activeToolFilter: undefined,
    activeToolMeta: undefined,
    scopedStats: selectScopedStats([account], MOCK_ADAPTERS, {}, undefined),
    accountCountByTool: new Map([[account.toolId, 1]]),
    clientStatuses: {},
    totalAccounts: 1,
    onSelectTool: vi.fn(),
    searchQuery: "",
    searchInputRef: createRef<HTMLInputElement>(),
    onSearchChange: vi.fn(),
    nav: "all",
    viewMode: "grouped",
    shownViewMode: "grouped",
    viewModeGroupRef: createRef<HTMLDivElement>(),
    viewModeIndicator: { left: 0, width: 0, ready: false },
    onViewModeChange: vi.fn(),
    ledgerSort: "risk",
    onCycleLedgerSort: vi.fn(),
    statusFilter: "all",
    onStatusFilterChange: vi.fn(),
    onToggleStatusFilter: vi.fn(),
    ...over,
  };
}

afterEach(cleanup);

describe("AccountsToolbar", () => {
  it("指标条即状态筛选：全部 / 挂载 / 待领取 / 待完善", () => {
    const onStatusFilterChange = vi.fn();
    const onToggleStatusFilter = vi.fn();
    render(
      <AccountsToolbar
        {...makeProps({
          statusFilter: "claimable",
          onStatusFilterChange,
          onToggleStatusFilter,
        })}
      />
    );

    const section = screen.getByRole("region", { name: "当前作用域核心指标" });
    expect(section.querySelectorAll("button")).toHaveLength(4);

    const allCard = screen.getByTitle("显示全部账号");
    fireEvent.click(allCard);
    expect(onStatusFilterChange).toHaveBeenCalledWith("all");

    const mountedCard = screen.getByTitle("仅显示本机客户端正在使用的账号");
    fireEvent.click(mountedCard);
    expect(onToggleStatusFilter).toHaveBeenCalledWith("active_client");

    // 当前筛选状态直接体现在 aria-pressed 上
    expect(screen.getByTitle("仅显示今日待领取额度的账号").getAttribute("aria-pressed")).toBe(
      "true"
    );
  });

  it("全部作用域下「纳管账号」显示总量，进入工具作用域后显示工具名", () => {
    const { rerender } = render(<AccountsToolbar {...makeProps()} />);
    expect(screen.getByTitle("显示全部账号").textContent).toContain("纳管账号");

    const tools = getVisibleTools(MOCK_ADAPTERS);
    rerender(
      <AccountsToolbar
        {...makeProps({
          activeToolFilter: account.toolId,
          activeToolMeta: tools.find((t) => t.id === account.toolId),
        })}
      />
    );
    expect(screen.getByTitle("显示全部账号").textContent).toContain(
      tools.find((t) => t.id === account.toolId)!.name
    );
  });

  it("搜索框受控：输入与清除都通过 onSearchChange 上抛", () => {
    const onSearchChange = vi.fn();
    const { rerender } = render(<AccountsToolbar {...makeProps({ onSearchChange })} />);

    const input = screen.getByLabelText("搜索账号") as HTMLInputElement;
    fireEvent.change(input, { target: { value: "Trae" } });
    expect(onSearchChange).toHaveBeenCalledWith("Trae");

    rerender(<AccountsToolbar {...makeProps({ searchQuery: "Trae", onSearchChange })} />);
    fireEvent.click(screen.getByRole("button", { name: "清除搜索" }));
    expect(onSearchChange).toHaveBeenLastCalledWith("");
  });

  it("showFilterToolbar 为假时不渲染搜索与视图切换", () => {
    render(<AccountsToolbar {...makeProps({ showFilterToolbar: false })} />);
    expect(screen.queryByLabelText("搜索账号")).toBeNull();
    expect(screen.queryByRole("group", { name: "分组" })).toBeNull();
  });

  it("全部作用域提供分组/列表/平铺三档视图，卡片档不出现", () => {
    const onViewModeChange = vi.fn();
    render(<AccountsToolbar {...makeProps({ onViewModeChange })} />);

    const group = screen.getByRole("group", { name: "分组" });
    expect(group.querySelectorAll("button")).toHaveLength(3);
    expect(screen.queryByRole("button", { name: "卡片" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "列表" }));
    expect(onViewModeChange).toHaveBeenCalledWith("ledger");
  });

  it("工具作用域下只保留卡片与列表两档", () => {
    render(
      <AccountsToolbar
        {...makeProps({
          nav: account.toolId,
          activeToolFilter: account.toolId,
        })}
      />
    );
    const group = screen.getByRole("group", { name: "分组" });
    expect(group.querySelectorAll("button")).toHaveLength(2);
    expect(screen.getByRole("button", { name: "卡片" })).toBeTruthy();
  });

  it("台账视图显示排序按钮，点击循环切换排序方式", () => {
    const onCycleLedgerSort = vi.fn();
    const { rerender } = render(
      <AccountsToolbar {...makeProps({ viewMode: "ledger", onCycleLedgerSort })} />
    );
    const sortBtn = screen.getByTitle("切换列表排序方式");
    fireEvent.click(sortBtn);
    expect(onCycleLedgerSort).toHaveBeenCalledTimes(1);

    rerender(
      <AccountsToolbar
        {...makeProps({ viewMode: "flat", shownViewMode: "flat", onCycleLedgerSort })}
      />
    );
    expect(screen.queryByTitle("切换列表排序方式")).toBeNull();
  });

  it("工具作用域回落到平铺时按真实渲染结果标记选中态", () => {
    render(
      <AccountsToolbar
        {...makeProps({
          nav: account.toolId,
          activeToolFilter: account.toolId,
          viewMode: "grouped",
          shownViewMode: "flat",
        })}
      />
    );
    expect(screen.getByRole("button", { name: "卡片" }).getAttribute("aria-pressed")).toBe("true");
    expect(screen.getByRole("button", { name: "列表" }).getAttribute("aria-pressed")).toBe("false");
  });
});
