// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { computeMockLogStats } from "../context/logStateUtils";
import { normalizeAppSettings } from "../context/settingsUtils";
import { INITIAL_ACCOUNTS, INITIAL_LOGS, MOCK_ADAPTERS } from "../data/mockStore";
import { toCstDayKey } from "../domain/selectors";
import { getToolBrandMeta } from "../domain/toolRegistry";

const resetSettingsDrafts = vi.fn();
const refreshClientStatuses = vi.fn().mockResolvedValue(undefined);
const launchToolClient = vi.fn().mockResolvedValue(undefined);

// 稳定引用：Dashboard 的 effect 依赖这些值，每次渲染返回新对象会造成无限循环
const ctxValue = vi.hoisted(() => ({ current: null as Record<string, unknown> | null }));
const poolStateOverride = vi.hoisted(() => ({ current: null as Record<string, unknown> | null }));
const onboardingAutoOpenOverride = vi.hoisted(() => ({
  fn: null as ((args: { hasAccounts: boolean; hasBoundAgents: boolean }) => boolean) | null,
  completed: null as (() => boolean) | null,
}));
vi.mock("../context/QwitchContext", () => ({
  useQwitch: () => ctxValue.current,
  useLogs: () => ctxValue.current,
  useOptionalLogs: () => ctxValue.current,
  useFeedback: () => ctxValue.current,
  useAppStatus: () => {
    const c = ctxValue.current as {
      batchProgress?: { running?: boolean } | null;
      updateInfo?: { updateAvailable?: boolean; latestVersion?: string } | null;
    } | null;
    return {
      batchRunning: Boolean(c?.batchProgress?.running),
      batchActive: Boolean(c?.batchProgress),
      updateAvailable: Boolean(c?.updateInfo?.updateAvailable),
      latestVersion: c?.updateInfo?.latestVersion ?? "",
    };
  },
  useToastActions: () => ctxValue.current,
  useOptionalQwitch: () => ctxValue.current,
}));
const baseCtx: Record<string, unknown> = {
  isInitializing: false,
  hasAccountSnapshot: true,
  hasApiProviderSnapshot: true,
  refreshAccounts: vi.fn().mockResolvedValue(true),
  refreshApiProviders: vi.fn().mockResolvedValue(undefined),
  isTauriRuntime: false,
  accounts: INITIAL_ACCOUNTS,
  apiProviders: [],
  logs: INITIAL_LOGS,
  logScope: "active",
  logStats: computeMockLogStats(INITIAL_LOGS),
  adapters: MOCK_ADAPTERS,
  refreshAllQuotas: vi.fn(),
  claimDailyBatch: vi.fn(),
  batchProgress: null,
  appSettings: normalizeAppSettings(),
  customClientPaths: {},
  clientStatuses: {},
  resetSettingsDrafts,
  refreshClientStatuses,
  launchToolClient,
  cstDayKey: toCstDayKey(Date.now()),
  theme: "light",
  toggleTheme: vi.fn(),
  quitApp: vi.fn(),
};
ctxValue.current = { ...baseCtx };
vi.mock("../context/usePoolPrototypeStore", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../context/usePoolPrototypeStore")>();
  const withOverride = <T extends object>(base: T): T =>
    poolStateOverride.current
      ? { ...base, ...(poolStateOverride.current as Partial<T>) }
      : base;
  return {
    ...actual,
    usePoolPrototype: () => withOverride(actual.usePoolPrototype()),
    usePoolActions: () => withOverride(actual.usePoolActions()),
    usePoolBindings: () => withOverride(actual.usePoolBindings()),
    usePoolGateway: () => withOverride(actual.usePoolGateway()),
    usePoolGatewayBusy: () => withOverride(actual.usePoolGatewayBusy()),
    usePoolTraces: () => withOverride(actual.usePoolTraces()),
    usePoolWorkspaceStatus: () => withOverride(actual.usePoolWorkspaceStatus()),
  };
});
vi.mock("../components/onboarding/onboardingPresets", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../components/onboarding/onboardingPresets")>();
  return {
    ...actual,
    shouldAutoOpenOnboarding: (args: { hasAccounts: boolean; hasBoundAgents: boolean }) =>
      onboardingAutoOpenOverride.fn
        ? onboardingAutoOpenOverride.fn(args)
        : actual.shouldAutoOpenOnboarding(args),
    isOnboardingCompleted: (bypassTestGuard?: boolean) =>
      onboardingAutoOpenOverride.completed
        ? onboardingAutoOpenOverride.completed()
        : actual.isOnboardingCompleted(bypassTestGuard),
  };
});
vi.mock("../components/onboarding/OnboardingWizard", () => ({
  OnboardingWizard: ({ detectedAgentIds }: { detectedAgentIds: Set<string> }) => (
    <div
      data-testid="onboarding-wizard"
      data-detected={Array.from(detectedAgentIds).sort().join(",")}
    />
  ),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("../components/AccountCard", () => ({ AccountCard: () => null }));
vi.mock("../components/BatchClaimBanner", () => ({ BatchClaimBanner: () => null }));
vi.mock("../components/ColdSwitchModal", () => ({ ColdSwitchModal: () => null }));
vi.mock("../components/ImportAccountModal", () => ({ ImportAccountModal: () => null }));
vi.mock("../components/ui/ConfirmDialog", () => ({ ConfirmDialog: () => null }));
vi.mock("../components/ToolBrandIcon", () => ({
  QwitchLogo: () => null,
  ToolBrandIcon: () => null,
}));
vi.mock("./dashboard/LogsView", () => ({
  LogsToolbar: () => <div data-testid="logs-toolbar" />,
  LogsPanel: () => <div data-testid="logs-panel" />,
}));
vi.mock("./dashboard/SettingsView", () => ({
  SettingsView: () => <div data-testid="settings-view" />,
}));

import { Dashboard } from "./Dashboard";
import { ONBOARDING_STORAGE_KEY } from "../components/onboarding/onboardingPresets";
import { setPluginCatalog } from "../domain/pluginCatalog";

beforeEach(() => {
  ctxValue.current = { ...baseCtx };
  poolStateOverride.current = null;
  onboardingAutoOpenOverride.fn = null;
  onboardingAutoOpenOverride.completed = null;
  setPluginCatalog([]);
  // 视图偏好会落盘，用例之间必须隔离，否则前一个用例切到「分组」会污染后一个
  localStorage.clear();
  // jsdom 未实现 Element.scrollTo
  Element.prototype.scrollTo = vi.fn() as unknown as typeof Element.prototype.scrollTo;
  vi.stubGlobal("__APP_VERSION__", "0.0.0-test");
  resetSettingsDrafts.mockClear();
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const navButton = (name: RegExp) =>
  screen.getAllByRole("button").find((b) => name.test(b.textContent ?? ""))!;

describe("Dashboard navigation", () => {
  it("starts on the all-accounts view with aria-current and a total count", () => {
    render(<Dashboard />);
    const mainAll = within(screen.getByRole("navigation", { name: "主功能导航" })).getAllByRole(
      "button"
    )[0];
    expect(mainAll.textContent).toContain("订阅账号");
    expect(mainAll.getAttribute("aria-current")).toBe("page");
    expect(mainAll.textContent).toContain(String(INITIAL_ACCOUNTS.length));
    expect(screen.queryByTestId("settings-view")).toBeNull();
    expect(screen.queryByTestId("logs-panel")).toBeNull();
  });

  it("首次装载未完成时不渲染工具行，避免先铺满再收缩", () => {
    // 适配器与账号是两次独立装载：旧实现先把 7 个内置工具全铺上，账号到位后才
    // 收缩成实际导入的几个，用户会看到一次明显的闪动
    ctxValue.current = { ...baseCtx, isInitializing: true, accounts: [], adapters: [] };
    render(<Dashboard />);
    const mainAll = within(screen.getByRole("navigation", { name: "主功能导航" })).getAllByRole(
      "button"
    )[0];
    expect(mainAll.textContent).toContain("—");
    expect(screen.queryByRole("button", { name: "账号视图导航" })).toBeNull();
    // 主内容区是骨架而不是「尚未导入任何账号」
    expect(screen.getByRole("status", { name: "正在加载本地账号库" })).toBeTruthy();
  });

  it("shows per-tool counts computed from the account list", () => {
    render(<Dashboard />);
    fireEvent.click(screen.getByRole("button", { name: "账号视图导航" }));
    const toolMenu = within(screen.getByRole("menu", { name: "账号视图导航" }));
    const [allItem, ...items] = toolMenu.getAllByRole("menuitem");
    expect(allItem.textContent).toContain("全部工具");
    expect(allItem.textContent!.endsWith(String(INITIAL_ACCOUNTS.length))).toBe(true);
    const counts = items.map((b) => Number(b.textContent!.match(/(\d+)\s*$/)?.[1]));
    const expected = new Map<string, number>();
    for (const a of INITIAL_ACCOUNTS) expected.set(a.toolId, (expected.get(a.toolId) ?? 0) + 1);
    expect(counts.reduce((x, y) => x + y, 0)).toBe(INITIAL_ACCOUNTS.length);
    for (const [toolId, n] of expected) {
      // 菜单项展示的是 `getToolBrandMeta` 解析后的名称（i18n 词典优先于 manifest），测试用同一套解析。
      const name = getToolBrandMeta(toolId, MOCK_ADAPTERS).name;
      const btn = items.find((b) => b.textContent!.includes(name))!;
      expect(btn.textContent!.endsWith(String(n))).toBe(true);
    }
  });

  it("moves aria-current and mounts the settings view", async () => {
    render(<Dashboard />);
    fireEvent.click(navButton(/设置与环境/));
    expect(navButton(/设置与环境/).getAttribute("aria-current")).toBe("page");
    expect(navButton(/订阅账号/).getAttribute("aria-current")).toBeNull();
    // 设置页是惰性分区（独立 chunk），首次进入需要等一次动态 import
    expect(await screen.findByTestId("settings-view")).toBeTruthy();
  });

  it("mounts the logs toolbar and panel on the logs view", () => {
    render(<Dashboard />);
    fireEvent.click(navButton(/操作日志/));
    expect(navButton(/操作日志/).getAttribute("aria-current")).toBe("page");
    expect(screen.getByTestId("logs-toolbar")).toBeTruthy();
    expect(screen.getByTestId("logs-panel")).toBeTruthy();
  });

  it("discards unsaved settings drafts only when leaving the settings view", () => {
    render(<Dashboard />);
    fireEvent.click(navButton(/操作日志/));
    expect(resetSettingsDrafts).not.toHaveBeenCalled();
    fireEvent.click(navButton(/设置与环境/));
    expect(resetSettingsDrafts).not.toHaveBeenCalled();
    fireEvent.click(navButton(/订阅账号/));
    expect(resetSettingsDrafts).toHaveBeenCalledTimes(1);
  });

  it("single-tool 1-account view with missing auth hides search toolbar, renders ghost card, and shows 授权后可签", () => {
    ctxValue.current = {
      ...baseCtx,
      accounts: [
        {
          id: "acc-dw-single",
          toolId: "doubaowork",
          label: "Lucky",
          uidMasked: "4311****39",
          status: "active",
          isActiveOnClient: true,
          hasApiToken: false,
          hasLocalSnapshot: true,
          updatedAt: new Date().toISOString(),
        },
      ],
    };

    render(<Dashboard />);
    // 本用例断言的是分组视图里的「补位卡」，显式选择而不依赖默认视图
    fireEvent.click(screen.getByRole("button", { name: "分组" }));
    fireEvent.click(screen.getByRole("button", { name: "账号视图导航" }));
    fireEvent.click(
      within(screen.getByRole("menu", { name: "账号视图导航" })).getByRole("menuitem", {
        name: /豆包工作/,
      })
    );

    expect(screen.queryByLabelText("搜索账号")).toBeNull();
    expect(screen.getByText("添加第 2 个 豆包工作 账号")).toBeTruthy();
    expect(screen.getByText("授权后可签")).toBeTruthy();
    expect(screen.queryByText("仅查额/切号")).toBeNull();
  });

  it("resets searchQuery and statusFilter when switching nav tabs", () => {
    render(<Dashboard />);
    const searchInput = screen.getByLabelText("搜索账号") as HTMLInputElement;
    fireEvent.change(searchInput, { target: { value: "Trae" } });
    expect(searchInput.value).toBe("Trae");

    fireEvent.click(screen.getByRole("button", { name: "账号视图导航" }));
    fireEvent.click(
      within(screen.getByRole("menu", { name: "账号视图导航" })).getByRole("menuitem", {
        name: /豆包工作/,
      })
    );
    expect(screen.queryByText("当前筛选条件下暂无匹配账号")).toBeNull();

    fireEvent.click(navButton(/订阅账号/));
    const resetInput = screen.getByLabelText("搜索账号") as HTMLInputElement;
    expect(resetInput.value).toBe("");
  });

  it("switches to agents and routing workspaces from the consolidated sidebar", () => {
    render(<Dashboard />);
    const mainNav = within(screen.getByRole("navigation", { name: "主功能导航" }));

    expect(mainNav.queryByRole("button", { name: /号池编排/ })).toBeNull();
    fireEvent.click(mainNav.getByRole("button", { name: /Agent 接入与调度/ }));
    expect(screen.getByRole("heading", { name: "Agent 接入与号池调度" })).toBeTruthy();

    fireEvent.click(mainNav.getByRole("button", { name: /路由观测/ }));
    expect(screen.getByRole("heading", { name: "网关路由观测与决策链路" })).toBeTruthy();
  });

  it("renders quick-launch client buttons in grouped and single-tool views", async () => {
    launchToolClient.mockClear();
    render(<Dashboard />);
    fireEvent.click(screen.getByRole("button", { name: "分组" }));

    const groupedLaunch = screen.getByRole("button", { name: /快捷启动 Trae CN 客户端/ });
    fireEvent.click(groupedLaunch);
    await waitFor(() => expect(launchToolClient).toHaveBeenCalledWith("trae_cn"));

    launchToolClient.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "账号视图导航" }));
    fireEvent.click(
      within(screen.getByRole("menu", { name: "账号视图导航" })).getByRole("menuitem", {
        name: /Trae CN/,
      })
    );

    const headerLaunch = screen.getByRole("button", { name: /快捷启动 Trae CN 客户端/ });
    await waitFor(() => expect((headerLaunch as HTMLButtonElement).disabled).toBe(false));
    fireEvent.click(headerLaunch);
    await waitFor(() => expect(launchToolClient).toHaveBeenCalledWith("trae_cn"));
  });
});

describe("Dashboard 导航可达性", () => {
  it("从工具子页点击侧栏「账号资产」可回到全部账号视图（不再出现点击无响应的死路）", () => {
    render(<Dashboard />);

    fireEvent.click(screen.getByRole("button", { name: "账号视图导航" }));
    fireEvent.click(
      within(screen.getByRole("menu", { name: "账号视图导航" })).getByRole("menuitem", {
        name: /豆包工作/,
      })
    );
    expect(screen.getByRole("button", { name: "账号视图导航" }).textContent).toContain("豆包工作");

    // 工具子页下侧栏「账号资产」同样高亮为当前分区，
    // 此时点击必须回到该分区根作用域，否则用户无法从侧栏回到全部账号。
    const mainNav = within(screen.getByRole("navigation", { name: "主功能导航" }));
    const accountAssets = mainNav.getAllByRole("button")[0];
    expect(accountAssets.textContent).toContain("订阅账号");
    fireEvent.click(accountAssets);

    expect(accountAssets.getAttribute("aria-current")).toBe("page");
    expect(screen.getByRole("button", { name: "账号视图导航" }).textContent).toContain("全部工具");
  });

  it("从日志页点击侧栏「账号资产」同样回到全部账号视图", () => {
    render(<Dashboard />);
    fireEvent.click(navButton(/操作日志/));
    fireEvent.click(navButton(/订阅账号/));

    expect(navButton(/订阅账号/).getAttribute("aria-current")).toBe("page");
  });

  it("侧栏保持纯一级导航（不含工具/厂商嵌套子项），并支持 56px 图标栏模式", () => {
    render(<Dashboard />);
    const mainNav = within(screen.getByRole("navigation", { name: "主功能导航" }));
    expect(mainNav.getAllByRole("button")).toHaveLength(4);

    const collapseBtn = screen.getByRole("button", { name: "收起侧栏" });
    fireEvent.click(collapseBtn);
    expect(localStorage.getItem("qwitch.sidebar.collapsed")).toBe("1");

    const expandBtn = screen.getByRole("button", { name: "展开侧栏" });
    fireEvent.click(expandBtn);
    expect(localStorage.getItem("qwitch.sidebar.collapsed")).toBe("0");
    expect(screen.getByRole("button", { name: "收起侧栏" })).toBeTruthy();
  });
});

describe("Dashboard 指标口径自洽", () => {
  /** 取文本中的第一个数字（KPI 卡主指标） */
  const firstNumber = (s: string) => s.match(/\d+/)?.[0];
  it("指标条数字即点击后台账里真实可见的账号数量", () => {
    render(<Dashboard />);
    // 断言基于列表行，显式切换而非依赖默认视图
    fireEvent.click(screen.getByRole("button", { name: "列表" }));

    const titles = [
      "显示全部账号",
      "仅显示本机客户端正在使用的账号",
      "仅显示今日待领取额度的账号",
      "仅显示凭据过期、风险暂停或待授权的账号",
    ];

    for (const title of titles) {
      const card = screen.getByTitle(title);
      const shown = firstNumber(card.textContent ?? "");
      fireEvent.click(card);
      const rows = screen
        .getAllByRole("row")
        .filter((r) => r.getAttribute("aria-rowindex") !== null);
      expect(rows.length).toBe(Number(shown));
    }
  });

  it("点击「需在卡片手动领取」切到今日待领筛选，方便定位手动领取账号", () => {
    render(<Dashboard />);
    const badge = screen.getByTitle(/豆包只能手动领取/);
    fireEvent.click(badge);
    const claimableCard = screen.getByTitle("仅显示今日待领取额度的账号");
    expect(claimableCard.getAttribute("aria-pressed")).toBe("true");
  });

  it("KPI 卡标签与筛选芯片标签一一对应，卡片数字即点击后可见的集合大小", () => {
    render(<Dashboard />);

    // 卡片标题即「点击后要看到的集合」的语义
    expect(screen.getByTitle("仅显示今日待领取额度的账号")).toBeTruthy();
    expect(screen.getByTitle("仅显示凭据过期、风险暂停或待授权的账号")).toBeTruthy();
    // 旧标题（与筛选语义不符）不再出现
    expect(screen.queryByText("凭据健康")).toBeNull();
    expect(screen.queryByText("今日签到")).toBeNull();
  });

  it("KPI 卡主指标与徽章数字之间不得连写，避免「2」+「10」被读成「210」", () => {
    render(<Dashboard />);
    const card = screen.getByTitle("仅显示凭据过期、风险暂停或待授权的账号");
    // 主指标后必须紧跟非数字字符，确保文本层不会出现歧义数字串
    expect(card.textContent).toMatch(/^待完善\d+正常/);
  });

  it("KPI 卡采用紧凑单行布局：左右分栏且标签与值区不互相折行挤压", () => {
    render(<Dashboard />);
    const card = screen.getByTitle("仅显示今日待领取额度的账号");
    expect(card.className).toContain("flex");
    expect(card.className).toContain("items-center");
    expect(card.className).toContain("justify-between");
  });

  it("点击侧栏「API 资产」仅渲染单份主体且不出现「返回全部厂商」", async () => {
    render(<Dashboard />);
    fireEvent.click(navButton(/API 资产/));
    // API 资产页是惰性分区（独立 chunk），首次进入需要等一次动态 import
    expect(await screen.findByText("还没有添加任何 API 厂商资产")).toBeTruthy();
    expect(screen.getAllByText("还没有添加任何 API 厂商资产")).toHaveLength(1);
    expect(screen.queryByText("返回全部厂商")).toBeNull();
    expect(screen.getAllByRole("button", { name: /添加 API 厂商/ })).toHaveLength(1);
  });

  it("全部账号顶栏副标题省略静态「本地加密库」前缀，仅展示工具数与最近同步时间", () => {
    render(<Dashboard />);
    const header = document.querySelector("header");
    expect(header).toBeTruthy();
    expect(header?.textContent).not.toContain("本地加密库");
    expect(header?.textContent).toMatch(/\d+ 个工具 · 最近同步/);
  });

  it("主题切换按钮移至侧边栏底栏，不再占用顶栏动作区", () => {
    render(<Dashboard />);
    const aside = document.querySelector("aside");
    const header = document.querySelector("header");
    expect(aside).toBeTruthy();
    expect(header).toBeTruthy();
    const toggleBtn = within(aside!).getByRole("button", { name: "切换深色或浅色主题" });
    expect(toggleBtn).toBeTruthy();
    expect(within(header!).queryByRole("button", { name: "切换深色或浅色主题" })).toBeNull();
    fireEvent.click(toggleBtn);
    expect(baseCtx.toggleTheme).toHaveBeenCalledTimes(1);
  });

  it("顶栏刷新按钮以无障碍纯图标按钮呈现", () => {
    render(<Dashboard />);
    const header = document.querySelector("header");
    expect(header).toBeTruthy();
    const refreshBtn = within(header!).getByRole("button", { name: "刷新全部" });
    expect(refreshBtn.textContent?.trim()).toBe("");
  });
});

describe("Dashboard onboarding cold-start race", () => {
  it("waits for isWorkspaceReady before deciding onboarding and preserves detectedAgentIds", () => {
    onboardingAutoOpenOverride.fn = ({ hasAccounts, hasBoundAgents }) =>
      !hasAccounts && !hasBoundAgents;

    ctxValue.current = { ...baseCtx, isTauriRuntime: true, isInitializing: false, accounts: [] };
    poolStateOverride.current = {
      isWorkspaceReady: false,
      hasWorkspaceSnapshot: false,
      agentBindings: [],
    };

    const { rerender } = render(<Dashboard />);
    // isWorkspaceReady 尚未就绪时既不提前弹引导，也不提前锁死判定
    expect(screen.queryByTestId("onboarding-wizard")).toBeNull();

    poolStateOverride.current = {
      isWorkspaceReady: true,
      hasWorkspaceSnapshot: true,
      agentBindings: [
        {
          agentId: "claude_code",
          name: "Claude Code",
          subtitle: "",
          protocol: "anthropic_messages",
          configPath: "~/.claude.json",
          installed: true,
          running: false,
          status: "unbound",
          mountedPoolIds: [],
          defaultModelKey: null,
          beforeSnippet: "",
          afterSnippet: "",
        },
      ],
    };

    rerender(<Dashboard />);
    const wizard = screen.getByTestId("onboarding-wizard");
    expect(wizard).toBeTruthy();
    expect(wizard.getAttribute("data-detected")).toBe("claude_code");
  });

  it("does not open onboarding when workspace has bound agents or existing API providers", () => {
    onboardingAutoOpenOverride.fn = ({ hasAccounts, hasBoundAgents }) =>
      !hasAccounts && !hasBoundAgents;

    ctxValue.current = {
      ...baseCtx,
      isTauriRuntime: true,
      isInitializing: false,
      accounts: [],
      apiProviders: [{ id: "api-1" }],
    };
    poolStateOverride.current = {
      isWorkspaceReady: true,
      hasWorkspaceSnapshot: true,
      agentBindings: [
        {
          agentId: "claude_code",
          name: "Claude Code",
          subtitle: "",
          protocol: "anthropic_messages",
          configPath: "~/.claude.json",
          installed: true,
          running: false,
          status: "unbound",
          mountedPoolIds: [],
          defaultModelKey: null,
          beforeSnippet: "",
          afterSnippet: "",
        },
      ],
    };

    render(<Dashboard />);
    expect(screen.queryByTestId("onboarding-wizard")).toBeNull();
  });

  it("读取失败的快照不触发引导判定，重试成功后才弹出向导", () => {
    onboardingAutoOpenOverride.fn = () => true;
    ctxValue.current = {
      ...baseCtx,
      isTauriRuntime: true,
      isInitializing: false,
      accounts: [],
      apiProviders: [],
      hasAccountSnapshot: false,
      hasApiProviderSnapshot: true,
    };
    poolStateOverride.current = {
      isWorkspaceReady: true,
      hasWorkspaceSnapshot: false,
      agentBindings: [],
    };

    const { rerender } = render(<Dashboard />);
    expect(screen.queryByTestId("onboarding-wizard")).toBeNull();

    ctxValue.current = { ...ctxValue.current, hasAccountSnapshot: true };
    poolStateOverride.current = {
      isWorkspaceReady: true,
      hasWorkspaceSnapshot: true,
      agentBindings: [],
    };
    rerender(<Dashboard />);
    expect(screen.getByTestId("onboarding-wizard")).toBeTruthy();
  });

  it("读取失败的快照不会给存量用户写入完成标记，读取成功后才补写", () => {
    onboardingAutoOpenOverride.completed = () => false;
    ctxValue.current = {
      ...baseCtx,
      isTauriRuntime: true,
      isInitializing: false,
      hasAccountSnapshot: false,
      hasApiProviderSnapshot: true,
    };
    poolStateOverride.current = {
      isWorkspaceReady: true,
      hasWorkspaceSnapshot: true,
      agentBindings: [],
    };

    const { rerender } = render(<Dashboard />);
    expect(window.localStorage.getItem(ONBOARDING_STORAGE_KEY)).toBeNull();

    ctxValue.current = { ...ctxValue.current, hasAccountSnapshot: true };
    rerender(<Dashboard />);
    expect(window.localStorage.getItem(ONBOARDING_STORAGE_KEY)).toBe("1");
  });

  it("启动期快照读取失败会短暂自动重试，耗尽后放行工作区且不弹引导、不写标记", async () => {
    vi.useFakeTimers();
    try {
      onboardingAutoOpenOverride.completed = () => false;
      onboardingAutoOpenOverride.fn = () => true;
      const refreshAccounts = vi.fn().mockResolvedValue(false);
      const refreshApiProviders = vi.fn().mockResolvedValue(undefined);
      const refreshWorkspace = vi.fn().mockResolvedValue(false);
      ctxValue.current = {
        ...baseCtx,
        isTauriRuntime: true,
        isInitializing: false,
        accounts: [],
        apiProviders: [],
        hasAccountSnapshot: false,
        hasApiProviderSnapshot: true,
        refreshAccounts,
        refreshApiProviders,
      };
      poolStateOverride.current = {
        isWorkspaceReady: true,
        hasWorkspaceSnapshot: true,
        agentBindings: [],
        refreshWorkspace,
      };

      render(<Dashboard />);
      expect(screen.queryByTestId("onboarding-wizard")).toBeNull();
      expect(refreshAccounts).not.toHaveBeenCalled();

      await act(async () => {
        await vi.advanceTimersByTimeAsync(250);
      });
      expect(refreshAccounts).toHaveBeenCalledTimes(1);

      await act(async () => {
        await vi.advanceTimersByTimeAsync(900);
      });
      expect(refreshAccounts).toHaveBeenCalledTimes(2);

      // 重试耗尽：放行工作区，不自动弹引导，也不写入完成标记
      expect(screen.queryByTestId("onboarding-wizard")).toBeNull();
      expect(screen.getByRole("navigation", { name: "主功能导航" })).toBeTruthy();
      expect(window.localStorage.getItem(ONBOARDING_STORAGE_KEY)).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("插件已有用户自定义状态时视为存量用户，不弹引导并补写完成标记", () => {
    onboardingAutoOpenOverride.completed = () => false;
    onboardingAutoOpenOverride.fn = ({ hasAccounts, hasBoundAgents }) =>
      !hasAccounts && !hasBoundAgents;
    setPluginCatalog([
      {
        id: "trae_cn",
        name: "Trae",
        kind: "egress",
        source: "builtin",
        enabled: false,
        added: true,
        order: 1,
        brand: { shortTagline: "" },
      },
    ]);
    ctxValue.current = {
      ...baseCtx,
      isTauriRuntime: true,
      isInitializing: false,
      accounts: [],
      apiProviders: [],
    };
    poolStateOverride.current = {
      isWorkspaceReady: true,
      hasWorkspaceSnapshot: true,
      agentBindings: [],
    };

    render(<Dashboard />);
    expect(screen.queryByTestId("onboarding-wizard")).toBeNull();
    expect(window.localStorage.getItem(ONBOARDING_STORAGE_KEY)).toBe("1");
  });
});
