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
    onCollapsedChange: vi.fn(),
    onAddAccount: vi.fn(),
    onOpenAgents: vi.fn(),
    onStartGateway: vi.fn(),
    onEnableCapsule: vi.fn(),
    onOpenRouting: vi.fn(),
    onDismiss: vi.fn(),
  };
}

describe("QuickstartChecklist", () => {
  it("shows 0 / 4 progress and triggers all four step actions", () => {
    const props = baseProps();
    render(<QuickstartChecklist {...props} />);

    expect(screen.getByText("0 / 4")).toBeTruthy();
    expect(screen.getByRole("progressbar").getAttribute("aria-valuenow")).toBe("0");

    fireEvent.click(screen.getByRole("button", { name: "添加账号" }));
    fireEvent.click(screen.getByRole("button", { name: "去接入" }));
    fireEvent.click(screen.getByRole("button", { name: "启动网关" }));
    fireEvent.click(screen.getByRole("button", { name: "开启驾驶舱" }));

    expect(props.onAddAccount).toHaveBeenCalledTimes(1);
    expect(props.onOpenAgents).toHaveBeenCalledTimes(1);
    expect(props.onStartGateway).toHaveBeenCalledTimes(1);
    expect(props.onEnableCapsule).toHaveBeenCalledTimes(1);
  });

  it("updates progress dynamically and displays completion actions at 4 / 4", () => {
    const props = {
      ...baseProps(),
      hasAccounts: true,
      hasBoundAgents: true,
    };
    const { rerender } = render(<QuickstartChecklist {...props} />);
    expect(screen.getByText("2 / 4")).toBeTruthy();
    expect(screen.getByTestId("quickstart-step-account").getAttribute("data-done")).toBe("true");
    expect(screen.getByTestId("quickstart-step-agent").getAttribute("data-done")).toBe("true");
    expect(screen.getByTestId("quickstart-step-gateway").getAttribute("data-done")).toBe("false");

    rerender(
      <QuickstartChecklist
        {...props}
        gatewayRunning
        capsuleEnabled
      />
    );
    expect(screen.getByText("4 / 4")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "查看路由追踪" }));
    expect(props.onOpenRouting).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button", { name: "完成并收起" }));
    expect(props.onDismiss).toHaveBeenCalledTimes(1);
  });

  it("supports collapsing, expanding, and dismissing", () => {
    const props = baseProps();
    render(<QuickstartChecklist {...props} />);

    const collapseBtn = screen.getByRole("button", { name: "收起上手清单" });
    fireEvent.click(collapseBtn);
    expect(props.onCollapsedChange).toHaveBeenCalledWith(true);
    expect(screen.queryByTestId("quickstart-step-account")).toBeNull();

    const expandBtn = screen.getByRole("button", { name: "展开上手清单" });
    fireEvent.click(expandBtn);
    expect(props.onCollapsedChange).toHaveBeenCalledWith(false);
    expect(screen.getByTestId("quickstart-step-account")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "关闭上手清单" }));
    expect(props.onDismiss).toHaveBeenCalledTimes(1);
  });
});
