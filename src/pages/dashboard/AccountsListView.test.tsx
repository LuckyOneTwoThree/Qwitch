// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MOCK_ADAPTERS } from "../../data/mockStore";
import { getToolBrandMeta, getVisibleTools } from "../../domain/toolRegistry";
import type { AccountSummary } from "../../types/qwitch";
import type { AccountGroup } from "./types";

const showToast = vi.fn();
vi.mock("../../context/QwitchContext", () => ({
  useQwitch: () => ({}),
  useFeedback: () => ({ showToast }),
  useToastActions: () => ({ showToast }),
}));
const invoke = vi.fn().mockResolvedValue(undefined);
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => invoke(...args) }));
vi.mock("../../components/ToolBrandIcon", () => ({
  QwitchLogo: () => null,
  ToolBrandIcon: () => null,
}));
vi.mock("../../components/UpdateBanner", () => ({ UpdateBanner: () => null }));
vi.mock("../../components/AccountCard", () => ({
  AccountCard: ({
    account,
    highlighted,
    onActiveChange,
  }: {
    account: AccountSummary;
    highlighted?: boolean;
    onActiveChange?: (active: boolean) => void;
  }) => (
    <div
      data-testid="account-card"
      id={`account-${account.id}`}
      data-highlighted={highlighted ? "true" : "false"}
    >
      {account.label}
      <button type="button" onClick={() => onActiveChange?.(true)}>
        activate-{account.id}
      </button>
      <button type="button" onClick={() => onActiveChange?.(false)}>
        deactivate-{account.id}
      </button>
    </div>
  ),
}));
vi.mock("../../components/ledger/AccountLedger", () => ({
  AccountLedger: ({ accounts }: { accounts: AccountSummary[] }) => (
    <div data-testid="account-ledger" data-count={accounts.length} />
  ),
}));
vi.mock("../../components/ui/ConfirmDialog", () => ({
  ConfirmDialog: ({ open, onConfirm }: { open: boolean; onConfirm: () => void }) =>
    open ? (
      <button type="button" onClick={onConfirm}>
        __confirm__
      </button>
    ) : null,
}));

import { AccountsListView, type AccountsListViewProps } from "./AccountsListView";

const account: AccountSummary = {
  id: "acc-1",
  toolId: "trae_cn",
  label: "Lucky",
  uidMasked: "4311****39",
  status: "active",
  isActiveOnClient: true,
  updatedAt: new Date().toISOString(),
};

function makeProps(over: Partial<AccountsListViewProps> = {}): AccountsListViewProps {
  const tools = getVisibleTools(MOCK_ADAPTERS);
  return {
    isInitializing: false,
    totalAccountCount: 1,
    migrationFrozen: false,
    onMigrationFrozenChange: vi.fn(),
    updateBannerDismissed: false,
    onDismissUpdateBanner: vi.fn(),
    onOpenSettings: vi.fn(),
    activeToolFilter: undefined,
    activeToolMeta: undefined,
    scopeAccounts: [account],
    clientStatuses: {},
    visibleTools: tools,
    launchingToolId: null,
    onLaunchToolClient: vi.fn(),
    onImport: vi.fn(),
    onOpenRestoreBackup: vi.fn(),
    nav: "all",
    viewMode: "ledger",
    onClearFilters: vi.fn(),
    filteredAccounts: [account],
    sortedFlatAccounts: [account],
    groupedModules: [],
    ledgerSort: "risk",
    onLedgerSortChange: vi.fn(),
    focusAccountId: null,
    selectedAccountIds: new Set<string>(),
    onSelectedIdsChange: vi.fn(),
    onOpenDetail: vi.fn(),
    onOpenBindModal: vi.fn(),
    isFiltered: false,
    ...over,
  };
}

const toolMeta = getToolBrandMeta("trae_cn", MOCK_ADAPTERS);

beforeEach(() => {
  showToast.mockClear();
  invoke.mockClear();
});
afterEach(cleanup);

describe("AccountsListView", () => {
  it("首次装载且作用域为空时渲染骨架而不是空态", () => {
    render(
      <AccountsListView {...makeProps({ isInitializing: true, scopeAccounts: [] })} />
    );
    expect(screen.getByRole("status", { name: "正在加载本地账号库" })).toBeTruthy();
    expect(screen.queryByText("尚未导入任何 AI 工具账号")).toBeNull();
  });

  it("空库展示导入入口与备份恢复入口", () => {
    const onImport = vi.fn();
    const onOpenRestoreBackup = vi.fn();
    render(
      <AccountsListView
        {...makeProps({
          totalAccountCount: 0,
          scopeAccounts: [],
          filteredAccounts: [],
          sortedFlatAccounts: [],
          onImport,
          onOpenRestoreBackup,
        })}
      />
    );

    expect(screen.getByText("尚未导入任何 AI 工具账号")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: /本机一键导入/ }));
    expect(onImport).toHaveBeenCalledWith("local_import");

    fireEvent.click(screen.getByRole("button", { name: /内置授权登录/ }));
    expect(onImport).toHaveBeenCalledWith("webview_oauth");

    fireEvent.click(screen.getByRole("button", { name: /恢复 .qwitch-backup 加密备份/ }));
    expect(onOpenRestoreBackup).toHaveBeenCalledTimes(1);
  });

  it("库里有账号但筛选无命中时给出清除筛选的出口", () => {
    const onClearFilters = vi.fn();
    render(
      <AccountsListView
        {...makeProps({
          filteredAccounts: [],
          sortedFlatAccounts: [],
          onClearFilters,
        })}
      />
    );

    expect(screen.getByText("当前筛选条件下暂无匹配账号")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "清除筛选条件" }));
    expect(onClearFilters).toHaveBeenCalledTimes(1);
  });

  it("平铺视图大账号库按行虚拟化，只渲染视口附近卡片", () => {
    const accounts = Array.from({ length: 100 }, (_, index) => ({
      ...account,
      id: `acc-${index}`,
      label: `Lucky ${index}`,
    }));
    render(
      <AccountsListView
        {...makeProps({
          viewMode: "flat",
          nav: "all",
          totalAccountCount: 100,
          scopeAccounts: accounts,
          filteredAccounts: accounts,
          sortedFlatAccounts: accounts,
        })}
      />
    );
    const cards = screen.getAllByTestId("account-card");
    expect(cards.length).toBeGreaterThan(0);
    expect(cards.length).toBeLessThan(100);
  });

  it("聚焦目标不在初始虚拟窗口时滚动到目标卡片并高亮", () => {
    const accounts = Array.from({ length: 100 }, (_, index) => ({
      ...account,
      id: `acc-${index}`,
      label: `Lucky ${index}`,
    }));
    const target = accounts[80];
    render(
      <AccountsListView
        {...makeProps({
          viewMode: "flat",
          nav: "all",
          totalAccountCount: 100,
          scopeAccounts: accounts,
          filteredAccounts: accounts,
          sortedFlatAccounts: accounts,
          focusAccountId: target.id,
        })}
      />
    );
    const card = document.getElementById(`account-${target.id}`);
    expect(card).toBeTruthy();
    expect(card?.getAttribute("data-highlighted")).toBe("true");
  });

  it("列数变化时保留已渲染卡片实例（不因重新分行卸载）", () => {
    const originalClientWidth = Object.getOwnPropertyDescriptor(Element.prototype, "clientWidth");
    let mockWidth = 640;
    Object.defineProperty(Element.prototype, "clientWidth", {
      configurable: true,
      get: () => mockWidth,
    });
    const observers: Array<{ cb: ResizeObserverCallback }> = [];
    class MockResizeObserver {
      cb: ResizeObserverCallback;
      constructor(cb: ResizeObserverCallback) {
        this.cb = cb;
        observers.push({ cb });
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    }
    vi.stubGlobal("ResizeObserver", MockResizeObserver);
    try {
      const accounts = Array.from({ length: 30 }, (_, index) => ({
        ...account,
        id: `acc-${index}`,
        label: `Lucky ${index}`,
      }));
      render(
        <AccountsListView
          {...makeProps({
            viewMode: "flat",
            nav: "all",
            totalAccountCount: 30,
            scopeAccounts: accounts,
            filteredAccounts: accounts,
            sortedFlatAccounts: accounts,
          })}
        />
      );
      const before = document.getElementById("account-acc-2");
      expect(before).toBeTruthy();
      mockWidth = 960;
      act(() => {
        observers.forEach((observer) => observer.cb([], {} as ResizeObserver));
      });
      expect(document.getElementById("account-acc-2")).toBe(before);
    } finally {
      vi.unstubAllGlobals();
      if (originalClientWidth) {
        Object.defineProperty(Element.prototype, "clientWidth", originalClientWidth);
      } else {
        delete (Element.prototype as unknown as Record<string, unknown>).clientWidth;
      }
    }
  });

  it("有进行中交互的卡片滚出虚拟窗口后仍保持挂载", async () => {
    const originalClientWidth = Object.getOwnPropertyDescriptor(Element.prototype, "clientWidth");
    const originalScrollY = Object.getOwnPropertyDescriptor(window, "scrollY");
    const originalGetBoundingClientRect = Element.prototype.getBoundingClientRect;
    const mockWidth = 640;
    let mockScrollY = 0;
    Object.defineProperty(Element.prototype, "clientWidth", {
      configurable: true,
      get: () => mockWidth,
    });
    Object.defineProperty(window, "scrollY", {
      configurable: true,
      get: () => mockScrollY,
    });
    // jsdom 没有布局：让元素随滚动上移，模拟真实浏览器里 listRect.top 为负值。
    Element.prototype.getBoundingClientRect = function () {
      return {
        top: -mockScrollY,
        bottom: 0,
        height: 0,
        width: 0,
        left: 0,
        right: 0,
        x: 0,
        y: -mockScrollY,
        toJSON: () => ({}),
      } as DOMRect;
    };
    const observers: Array<{ cb: ResizeObserverCallback }> = [];
    class MockResizeObserver {
      cb: ResizeObserverCallback;
      constructor(cb: ResizeObserverCallback) {
        this.cb = cb;
        observers.push({ cb });
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    }
    vi.stubGlobal("ResizeObserver", MockResizeObserver);
    try {
      const accounts = Array.from({ length: 30 }, (_, index) => ({
        ...account,
        id: `acc-${index}`,
        label: `Lucky ${index}`,
      }));
      render(
        <AccountsListView
          {...makeProps({
            viewMode: "flat",
            nav: "all",
            totalAccountCount: 30,
            scopeAccounts: accounts,
            filteredAccounts: accounts,
            sortedFlatAccounts: accounts,
          })}
        />
      );
      expect(document.getElementById("account-acc-0")).toBeTruthy();
      fireEvent.click(screen.getByText("activate-acc-0"));
      mockScrollY = 3000;
      await act(async () => {
        window.dispatchEvent(new Event("scroll"));
        await new Promise((resolve) => setTimeout(resolve, 30));
      });
      expect(document.getElementById("account-acc-0")).toBeTruthy();
      fireEvent.click(screen.getByText("deactivate-acc-0"));
      expect(document.getElementById("account-acc-0")).toBeNull();
    } finally {
      vi.unstubAllGlobals();
      if (originalClientWidth) {
        Object.defineProperty(Element.prototype, "clientWidth", originalClientWidth);
      } else {
        delete (Element.prototype as unknown as Record<string, unknown>).clientWidth;
      }
      if (originalScrollY) {
        Object.defineProperty(window, "scrollY", originalScrollY);
      } else {
        delete (window as unknown as Record<string, unknown>).scrollY;
      }
      Element.prototype.getBoundingClientRect = originalGetBoundingClientRect;
    }
  });

  it("行高使用实测值，不把低于估算值的行抬高到 190px", async () => {
    const originalClientWidth = Object.getOwnPropertyDescriptor(Element.prototype, "clientWidth");
    const originalScrollY = Object.getOwnPropertyDescriptor(window, "scrollY");
    const originalGetBoundingClientRect = Element.prototype.getBoundingClientRect;
    let mockScrollY = 0;
    Object.defineProperty(Element.prototype, "clientWidth", {
      configurable: true,
      get: () => 640,
    });
    Object.defineProperty(window, "scrollY", {
      configurable: true,
      get: () => mockScrollY,
    });
    Element.prototype.getBoundingClientRect = function () {
      return {
        top: -mockScrollY,
        bottom: 120 - mockScrollY,
        height: 120,
        width: 300,
        left: 0,
        right: 300,
        x: 0,
        y: -mockScrollY,
        toJSON: () => ({}),
      } as DOMRect;
    };
    vi.stubGlobal(
      "ResizeObserver",
      class {
        observe() {}
        unobserve() {}
        disconnect() {}
      }
    );
    try {
      const accounts = Array.from({ length: 30 }, (_, index) => ({
        ...account,
        id: `acc-${index}`,
        label: `Lucky ${index}`,
      }));
      const { container } = render(
        <AccountsListView
          {...makeProps({
            viewMode: "flat",
            nav: "all",
            totalAccountCount: 30,
            scopeAccounts: accounts,
            filteredAccounts: accounts,
            sortedFlatAccounts: accounts,
          })}
        />
      );
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 30));
      });
      // 每行实测 120px：768px 视口可见 7 行 + 2 行 overscan = 9 行 = 18 张卡片；
      // 若被 190px 下限抬高，只会渲染 7 行 = 14 张。
      expect(container.querySelectorAll('[id^="account-acc-"]').length).toBe(18);
      mockScrollY = 1080;
      await act(async () => {
        window.dispatchEvent(new Event("scroll"));
        await new Promise((resolve) => setTimeout(resolve, 30));
      });
      const spacerHeights = Array.from(
        container.querySelectorAll<HTMLElement>('div[aria-hidden="true"]')
      ).map((el) => el.style.height);
      // 滚到第 9 行（9 × 120 = 1080）后，前 7 行占位应为 7 × 120 = 840px；
      // 若按 190px 下限计算会是 7 × 190 = 1330px。
      expect(spacerHeights).toContain("840px");
    } finally {
      vi.unstubAllGlobals();
      if (originalClientWidth) {
        Object.defineProperty(Element.prototype, "clientWidth", originalClientWidth);
      } else {
        delete (Element.prototype as unknown as Record<string, unknown>).clientWidth;
      }
      if (originalScrollY) {
        Object.defineProperty(window, "scrollY", originalScrollY);
      } else {
        delete (window as unknown as Record<string, unknown>).scrollY;
      }
      Element.prototype.getBoundingClientRect = originalGetBoundingClientRect;
    }
  });

  it("台账视图把过滤后的账号交给台账组件", () => {
    render(<AccountsListView {...makeProps({ viewMode: "ledger" })} />);
    expect(screen.getByTestId("account-ledger").getAttribute("data-count")).toBe("1");
  });

  it("分组视图按模块渲染账号，并在单账号模块补一张「添加第 2 个」入口", () => {
    const onImport = vi.fn();
    const groups: AccountGroup[] = [
      {
        id: "trae_cn",
        name: toolMeta.name,
        accounts: [account],
        activeAccount: account,
        isRunning: false,
        runningState: "stopped",
      },
    ];
    render(
      <AccountsListView
        {...makeProps({ viewMode: "grouped", groupedModules: groups, onImport })}
      />
    );

    expect(screen.getByTestId("account-card")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: /添加第 2 个/ }));
    expect(onImport).toHaveBeenCalledWith(undefined, "trae_cn");
  });

  it("筛选命中时不渲染补位卡，避免与「无匹配」语义打架", () => {
    const groups: AccountGroup[] = [
      {
        id: "trae_cn",
        name: toolMeta.name,
        accounts: [account],
        activeAccount: account,
        isRunning: false,
        runningState: "stopped",
      },
    ];
    render(
      <AccountsListView
        {...makeProps({ viewMode: "grouped", groupedModules: groups, isFiltered: true })}
      />
    );
    expect(screen.queryByRole("button", { name: /添加第 2 个/ })).toBeNull();
  });

  it("工具作用域平铺视图渲染模块操作条：快捷启动带上工具 id 上抛", () => {
    const onLaunchToolClient = vi.fn();
    render(
      <AccountsListView
        {...makeProps({
          nav: "trae_cn",
          viewMode: "flat",
          activeToolFilter: "trae_cn",
          activeToolMeta: toolMeta,
          onLaunchToolClient,
        })}
      />
    );

    const launch = screen.getByRole("button", { name: /快捷启动/ });
    fireEvent.click(launch);
    expect(onLaunchToolClient).toHaveBeenCalledWith("trae_cn");

    fireEvent.click(screen.getByRole("button", { name: /添加账号/ }));
  });

  it("启动进行中时模块条的快捷启动按钮被禁用", () => {
    render(
      <AccountsListView
        {...makeProps({
          nav: "trae_cn",
          viewMode: "flat",
          activeToolFilter: "trae_cn",
          activeToolMeta: toolMeta,
          launchingToolId: "trae_cn",
        })}
      />
    );
    expect(
      (screen.getByRole("button", { name: /快捷启动/ }) as HTMLButtonElement).disabled
    ).toBe(true);
  });

  it("迁移冻结横幅可确认恢复，确认后调用后端并复位冻结态", async () => {
    const onMigrationFrozenChange = vi.fn();
    render(
      <AccountsListView
        {...makeProps({ migrationFrozen: true, onMigrationFrozenChange })}
      />
    );

    expect(screen.getByText(/已进入换机交接冻结态/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "恢复本机运行" }));
    fireEvent.click(screen.getByRole("button", { name: "__confirm__" }));

    await waitFor(() => expect(invoke).toHaveBeenCalledWith("resume_after_migration_freeze"));
    expect(onMigrationFrozenChange).toHaveBeenCalledWith(false);
  });
});
