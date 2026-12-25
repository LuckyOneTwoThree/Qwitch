// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AccountSummary } from "../../types/qwitch";

vi.mock("../../context/QwitchContext", () => ({
  useQwitch: () => ({
    adapters: [],
    clientStatuses: {},
    refreshAccountQuota: vi.fn(),
    refreshAccountQuotas: vi.fn(),
    claimDailyBatch: vi.fn(),
    requestColdSwitch: vi.fn(),
    toggleAccountDisabled: vi.fn(),
    toggleAccountsDisabled: vi.fn(),
    deleteAccount: vi.fn(),
    launchToolClient: vi.fn(),
  }),
  useFeedback: () => ({ batchProgress: null }),
}));
vi.mock("../ToolBrandIcon", () => ({ ToolBrandIcon: () => null }));
vi.mock("../ui/OverflowMenu", () => ({ OverflowMenu: () => null }));
vi.mock("../ui/ConfirmDialog", () => ({ ConfirmDialog: () => null }));
vi.mock("../DoubaoManualClaimModal", () => ({ DoubaoManualClaimModal: () => null }));

import { AccountLedger } from "./AccountLedger";
import { sortLedgerAccounts } from "./ledgerModel";

const mkAccount = (index: number): AccountSummary => ({
  id: `acc-${index}`,
  toolId: "trae_cn",
  label: `Account ${index}`,
  uidMasked: `uid-${index}`,
  status: "active",
  isActiveOnClient: false,
  updatedAt: "2026-11-20T10:00:00Z",
});

afterEach(cleanup);

describe("AccountLedger 虚拟化", () => {
  it("大账号列表只渲染视口附近的行，同时保留完整 aria-rowcount", () => {
    const accounts = Array.from({ length: 200 }, (_, index) => mkAccount(index));
    render(
      <AccountLedger
        accounts={accounts}
        sort="risk"
        onSortChange={vi.fn()}
        selectedIds={new Set()}
        onSelectedIdsChange={vi.fn()}
      />
    );
    const grid = screen.getByRole("grid");
    expect(grid.getAttribute("aria-rowcount")).toBe("200");
    const rows = screen.getAllByRole("row");
    expect(rows.length).toBeGreaterThan(1);
    expect(rows.length).toBeLessThan(60);
  });

  it("高亮目标不在初始虚拟窗口时先滚动到目标行", () => {
    const accounts = Array.from({ length: 200 }, (_, index) => mkAccount(index));
    const target = sortLedgerAccounts(accounts, "risk")[150];
    render(
      <AccountLedger
        accounts={accounts}
        sort="risk"
        highlightedAccountId={target.id}
        onSortChange={vi.fn()}
        selectedIds={new Set()}
        onSelectedIdsChange={vi.fn()}
      />
    );
    const row = document.getElementById(`account-${target.id}`);
    expect(row).toBeTruthy();
    expect(row?.className).toContain("account-focus-row");
  });

  it("键盘 End 跳到未渲染的末行时先滚动窗口再聚焦", () => {
    const accounts = Array.from({ length: 200 }, (_, index) => mkAccount(index));
    render(
      <AccountLedger
        accounts={accounts}
        sort="risk"
        onSortChange={vi.fn()}
        selectedIds={new Set()}
        onSelectedIdsChange={vi.fn()}
      />
    );
    const firstRow = screen.getAllByRole("row")[1];
    fireEvent.keyDown(firstRow, { key: "End" });
    const active = document.activeElement as HTMLElement | null;
    expect(active?.getAttribute("aria-rowindex")).toBe("201");
  });

  it("活跃行滚出虚拟窗口后仍有可聚焦行（tabIndex=0）", () => {
    const accounts = Array.from({ length: 200 }, (_, index) => mkAccount(index));
    const target = sortLedgerAccounts(accounts, "risk")[150];
    render(
      <AccountLedger
        accounts={accounts}
        sort="risk"
        highlightedAccountId={target.id}
        onSortChange={vi.fn()}
        selectedIds={new Set()}
        onSelectedIdsChange={vi.fn()}
      />
    );
    const rows = Array.from(document.querySelectorAll<HTMLElement>('[role="row"][data-row-index]'));
    expect(rows.length).toBeGreaterThan(0);
    expect(rows.filter((row) => row.getAttribute("tabindex") === "0")).toHaveLength(1);
  });
});
