// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { QuickstartChecklist } from "./QuickstartChecklist";

afterEach(() => {
  cleanup();
});

function baseProps() {
  return {
    hasAccounts: false,
    hasBoundAgents: false,
    detectedAgentCount: 2,
    gatewayRunning: false,
    gatewayAddr: "127.0.0.1:8187",
    gatewayBusy: false,
    capsuleEnabled: false,
    capsuleBusy: false,
    onAddAccount: vi.fn(),
    onOpenAgents: vi.fn(),
    onStartGateway: vi.fn(),
    onEnableCapsule: vi.fn(),
    onOpenRouting: vi.fn(),
    onDismiss: vi.fn(),
  };
}

describe("QuickstartChecklist", () => {
  it("renders compact sidebar mini card by default and opens popover on click", () => {
    const props = baseProps();
    render(<QuickstartChecklist {...props} />);

    expect(screen.getByText("0 / 4")).toBeTruthy();
    expect(screen.getByText("下一步：添加首个订阅账号")).toBeTruthy();
    expect(screen.queryByRole("dialog")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "3 分钟快速上手" }));
    expect(screen.getByRole("dialog")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "添加账号" }));
    expect(props.onAddAccount).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "3 分钟快速上手" }));
    fireEvent.click(screen.getByRole("button", { name: "去接入" }));
    expect(props.onOpenAgents).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "3 分钟快速上手" }));
    fireEvent.click(screen.getByRole("button", { name: "启动网关" }));
    expect(props.onStartGateway).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "3 分钟快速上手" }));
    fireEvent.click(screen.getByRole("button", { name: "开启驾驶舱" }));
    expect(props.onEnableCapsule).toHaveBeenCalledTimes(1);
  });

  it("updates progress dynamically and displays completion actions at 4 / 4", () => {
    const props = {
      ...baseProps(),
      hasAccounts: true,
      hasBoundAgents: true,
      defaultOpen: true,
    };
    const { rerender } = render(<QuickstartChecklist {...props} />);
    expect(screen.getAllByText("2 / 4").length).toBeGreaterThanOrEqual(1);
    expect(screen.getByTestId("quickstart-step-account").getAttribute("data-done")).toBe("true");
    expect(screen.getByTestId("quickstart-step-agent").getAttribute("data-done")).toBe("true");
    expect(screen.getByTestId("quickstart-step-gateway").getAttribute("data-done")).toBe("false");

    rerender(<QuickstartChecklist {...props} gatewayRunning capsuleEnabled />);
    expect(screen.getAllByText("4 / 4").length).toBeGreaterThanOrEqual(1);
    fireEvent.click(screen.getByRole("button", { name: "查看路由追踪" }));
    expect(props.onOpenRouting).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "3 分钟快速上手" }));
    fireEvent.click(screen.getByRole("button", { name: "完成并收起" }));
    expect(props.onDismiss).toHaveBeenCalledTimes(1);
  });

  it("supports collapsed sidebar rail trigger, backdrop click, Escape close, and dismiss", () => {
    const props = { ...baseProps(), sidebarCollapsed: true };
    render(<QuickstartChecklist {...props} />);

    const trigger = screen.getByRole("button", { name: "3 分钟快速上手" });
    fireEvent.click(trigger);
    expect(screen.getByRole("dialog")).toBeTruthy();

    fireEvent.click(screen.getByTestId("quickstart-backdrop"));
    expect(screen.queryByRole("dialog")).toBeNull();

    fireEvent.click(trigger);
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();

    fireEvent.click(trigger);
    fireEvent.click(screen.getByRole("button", { name: "关闭上手清单" }));
    expect(props.onDismiss).toHaveBeenCalledTimes(1);
  });
});
