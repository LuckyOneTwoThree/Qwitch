// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { GatewayRuntimeState } from "../../types/pool";

vi.mock("../../components/ToolBrandIcon", () => ({
  QwitchLogo: () => null,
  ToolBrandIcon: () => null,
}));

import { DashboardSidebar, type DashboardSidebarProps } from "./DashboardSidebar";

const gateway: GatewayRuntimeState = {
  running: false,
  host: "127.0.0.1",
  port: 8787,
  bridgeRuntime: "bun_ready",
  bridgeVersion: "1.0.0",
  globalProxyDetected: false,
};

function makeProps(over: Partial<DashboardSidebarProps> = {}): DashboardSidebarProps {
  return {
    collapsed: false,
    onExpand: vi.fn(),
    onCollapse: vi.fn(),
    reservesTrafficLightSpace: false,
    isWindows: false,
    onTitleBarMouseDown: vi.fn(),
    onTitleBarDoubleClick: vi.fn(),
    nav: "all",
    isAccountSection: true,
    isApiAssetsSection: false,
    isInitializing: false,
    subscriptionCount: 3,
    apiKeyCount: 1,
    boundAgentCount: 2,
    agentBindingCount: 4,
    driftedAgentCount: 0,
    traceCount: 5,
    activeLogCount: 6,
    gateway,
    gatewayBusy: false,
    onToggleGateway: vi.fn(),
    updateAvailable: false,
    updateVersion: "",
    updateInstalling: false,
    updatePrimaryLabel: "",
    onRunUpdatePrimaryAction: vi.fn(),
    theme: "light",
    onToggleTheme: vi.fn(),
    closeToTray: false,
    onRequestQuit: vi.fn(),
    onOpenPalette: vi.fn(),
    onNavigateAccounts: vi.fn(),
    onNavigateApiAssets: vi.fn(),
    onNavigateAgents: vi.fn(),
    onNavigateRouting: vi.fn(),
    onNavigateLogs: vi.fn(),
    onNavigateSettings: vi.fn(),
    ...over,
  };
}

afterEach(cleanup);

describe("DashboardSidebar", () => {
  it("展开态展示两段一级导航，并按当前分区标记 aria-current", () => {
    const props = makeProps({ nav: "logs" });
    render(<DashboardSidebar {...props} />);

    const mainNav = screen.getByRole("navigation", { name: "主功能导航" });
    expect(within(mainNav).getAllByRole("button")).toHaveLength(4);
    const systemNav = screen.getByRole("navigation", { name: "系统管理导航" });
    expect(within(systemNav).getAllByRole("button")).toHaveLength(2);

    // 当前分区（操作日志）只有它自己是 aria-current
    const logsBtn = within(systemNav).getByRole("button", { name: /操作日志/ });
    expect(logsBtn.getAttribute("aria-current")).toBe("page");
    expect(
      within(mainNav).getByRole("button", { name: /订阅账号/ }).getAttribute("aria-current")
    ).toBeNull();
  });

  it("计数来自 props：订阅数 / API Key 数 / Agent 绑定比 / 日志数", () => {
    render(<DashboardSidebar {...makeProps()} />);
    const mainNav = screen.getByRole("navigation", { name: "主功能导航" });
    expect(within(mainNav).getByRole("button", { name: /订阅账号/ }).textContent).toContain("3");
    expect(within(mainNav).getByRole("button", { name: /API 资产/ }).textContent).toContain("1");
    expect(
      within(mainNav).getByRole("button", { name: /Agent 接入与调度/ }).textContent
    ).toContain("2/4");
    const systemNav = screen.getByRole("navigation", { name: "系统管理导航" });
    expect(within(systemNav).getByRole("button", { name: /操作日志/ }).textContent).toContain("6");
  });

  it("首次装载未完成时计数位显示占位符而不是 0", () => {
    render(<DashboardSidebar {...makeProps({ isInitializing: true, subscriptionCount: 0 })} />);
    const mainNav = screen.getByRole("navigation", { name: "主功能导航" });
    expect(within(mainNav).getByRole("button", { name: /订阅账号/ }).textContent).toContain("—");
  });

  it("折叠态只保留图标入口，点击展开按钮回到展开态", () => {
    const onExpand = vi.fn();
    render(<DashboardSidebar {...makeProps({ collapsed: true, onExpand })} />);

    // 折叠态不渲染分组标题与计数文本
    expect(screen.queryByText("工作台与路由")).toBeNull();
    const mainNav = screen.getByRole("navigation", { name: "主功能导航" });
    expect(mainNav.textContent).toBe("");

    fireEvent.click(screen.getByRole("button", { name: "展开侧栏" }));
    expect(onExpand).toHaveBeenCalledTimes(1);
  });

  it("展开按钮/收起按钮分别回调 onExpand 与 onCollapse", () => {
    const onCollapse = vi.fn();
    render(<DashboardSidebar {...makeProps({ onCollapse })} />);
    fireEvent.click(screen.getByRole("button", { name: "收起侧栏" }));
    expect(onCollapse).toHaveBeenCalledTimes(1);
  });

  it("网关按钮文案跟随运行态，并回调 onToggleGateway", () => {
    const onToggleGateway = vi.fn();
    const { rerender } = render(
      <DashboardSidebar {...makeProps({ gateway, onToggleGateway })} />
    );
    expect(screen.getByText("网关已关闭")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "启动网关" }));
    expect(onToggleGateway).toHaveBeenCalledTimes(1);

    rerender(
      <DashboardSidebar
        {...makeProps({ gateway: { ...gateway, running: true }, onToggleGateway })}
      />
    );
    expect(screen.getByText("网关运行中")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "停止网关" }));
    expect(onToggleGateway).toHaveBeenCalledTimes(2);
  });

  it("网关切换进行中时按钮标记 aria-busy 且禁用", () => {
    render(<DashboardSidebar {...makeProps({ gatewayBusy: true })} />);
    const btn = screen.getByRole("button", { name: "启动网关" });
    expect(btn.getAttribute("aria-busy")).toBe("true");
    expect((btn as HTMLButtonElement).disabled).toBe(true);
  });

  it("有更新时展示升级入口，点击回调 onRunUpdatePrimaryAction", () => {
    const onRunUpdatePrimaryAction = vi.fn();
    render(
      <DashboardSidebar
        {...makeProps({
          updateAvailable: true,
          updateVersion: "0.12.0",
          updatePrimaryLabel: "立即下载",
          onRunUpdatePrimaryAction,
        })}
      />
    );
    expect(screen.getByText("新版本可升级")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "立即下载" }));
    expect(onRunUpdatePrimaryAction).toHaveBeenCalledTimes(1);
  });

  it("底栏主题切换与退出各自回调", () => {
    const onToggleTheme = vi.fn();
    const onRequestQuit = vi.fn();
    render(<DashboardSidebar {...makeProps({ onToggleTheme, onRequestQuit })} />);

    fireEvent.click(screen.getByRole("button", { name: "切换深色或浅色主题" }));
    expect(onToggleTheme).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "退出 Qwitch" }));
    expect(onRequestQuit).toHaveBeenCalledTimes(1);
  });

  it("一级导航点击只表达「跳到哪个分区」", () => {
    const onNavigateAgents = vi.fn();
    const onNavigateSettings = vi.fn();
    render(<DashboardSidebar {...makeProps({ onNavigateAgents, onNavigateSettings })} />);

    fireEvent.click(
      within(screen.getByRole("navigation", { name: "主功能导航" })).getByRole("button", {
        name: /Agent 接入与调度/,
      })
    );
    expect(onNavigateAgents).toHaveBeenCalledTimes(1);

    fireEvent.click(
      within(screen.getByRole("navigation", { name: "系统管理导航" })).getByRole("button", {
        name: /设置与环境/,
      })
    );
    expect(onNavigateSettings).toHaveBeenCalledTimes(1);
  });
});
