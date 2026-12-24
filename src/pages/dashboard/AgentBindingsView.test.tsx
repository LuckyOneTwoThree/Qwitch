// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { PoolPrototypeProvider } from "../../context/usePoolPrototypeStore";
import { AgentBindingsView } from "./AgentBindingsView";

describe("AgentBindingsView (Dual-Workspace: Agent 接入 | 调度方案)", () => {
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  function renderView() {
    return render(
      <PoolPrototypeProvider>
        <AgentBindingsView />
      </PoolPrototypeProvider>
    );
  }

  it("renders Agent 接入 workspace with card-based plan binding, read-only effective default model picker, DSH drift repair, and generic endpoint card", () => {
    renderView();

    // Workspace 1 is active by default
    expect(screen.getByTestId("agents-workspace")).toBeTruthy();
    expect(screen.getByTestId("agent-plan-selector")).toBeTruthy();
    expect(screen.getByTestId("agent-effective-models")).toBeTruthy();

    // Zero model checkboxes or account priority queues inside Agent 接入 view
    expect(screen.queryByTestId("plan-models-panel")).toBeNull();
    expect(screen.queryByTestId("plan-accounts-panel")).toBeNull();

    // Effective models card allows clicking a model to set startup default
    const effectiveSection = screen.getByTestId("agent-effective-models");
    const effectiveButtons = within(effectiveSection).getAllByRole("button", {
      pressed: false,
    });
    if (effectiveButtons.length > 0) {
      fireEvent.click(effectiveButtons[0]);
      expect(effectiveButtons[0].getAttribute("aria-pressed")).toBe("true");
    }

    // Unbind card detaches Agent without deleting any plan
    const unboundCard = screen.getByTestId("plan-card-unbound");
    fireEvent.click(unboundCard);
    expect(unboundCard.getAttribute("aria-checked")).toBe("true");
    expect(screen.getByText(/当前 Agent 未绑定方案/)).toBeTruthy();

    // Re-bind to first available plan card
    const firstPlanRadio = within(screen.getByTestId("agent-plan-selector")).getAllByRole(
      "radio"
    )[0];
    fireEvent.click(firstPlanRadio);
    expect(firstPlanRadio.getAttribute("aria-checked")).toBe("true");

    // Switch to DSH Agent and verify drift repair modal opens cleanly
    const dshRailItem = screen.getByTestId("agent-rail-item-dsh");
    fireEvent.click(dshRailItem);
    const repairBtn = screen.queryByRole("button", { name: /修复漂移/ });
    if (repairBtn) {
      fireEvent.click(repairBtn);
      const modal = screen.getByRole("dialog");
      expect(modal).toBeTruthy();
      const closeBtn = within(modal).getByRole("button", { name: /取消|关闭/ });
      fireEvent.click(closeBtn);
    }

    // Generic endpoint card supports switching between Shell / Cline / Cursor presets
    const clinePreset = screen.getByRole("button", { name: /Cline/i });
    fireEvent.click(clinePreset);
    expect(screen.getByText(/"apiProvider": "openai"/)).toBeTruthy();
  });

  it("supports creating a routing plan from Agent 接入, cross-jumping via 编辑此方案, and directly editing models, account queue, and bound Agents in 调度方案", async () => {
    renderView();

    // Create a new plan from Agent 接入
    fireEvent.click(screen.getByTestId("agent-new-plan-btn"));
    const nameInput = screen.getByLabelText(/方案名称/);
    fireEvent.change(nameInput, { target: { value: "轻量省额度方案" } });
    fireEvent.click(screen.getByRole("button", { name: /创建方案/ }));

    // New plan card appears in both the plan selector and the Agent rail badge
    const createdPlanMatches = await screen.findAllByText("轻量省额度方案");
    expect(createdPlanMatches.length).toBeGreaterThanOrEqual(2);

    // Jump from Agent 接入 directly into 调度方案 via 编辑此方案
    const editPlanBtn = screen.getByRole("button", { name: /编辑此方案/ });
    fireEvent.click(editPlanBtn);

    expect(await screen.findByTestId("routing-plans-workspace")).toBeTruthy();
    expect(screen.getByTestId("plan-editor-panel")).toBeTruthy();
    expect(screen.getByTestId("plan-models-panel")).toBeTruthy();

    // Toggle a model directly on the plan in 模型目录 tab
    const modelCards = within(screen.getByTestId("plan-models-panel")).getAllByTestId(
      /^plan-model-card-/
    );
    expect(modelCards.length).toBeGreaterThan(0);
    const initialPressed = modelCards[0].getAttribute("aria-pressed");
    fireEvent.click(modelCards[0]);
    expect(modelCards[0].getAttribute("aria-pressed")).not.toBe(initialPressed);

    // Switch to 账号调度 tab and verify account queue & strategy controls
    const accountsTab = screen.getByRole("radio", { name: /账号调度/ });
    fireEvent.click(accountsTab);
    expect(screen.getByTestId("plan-accounts-panel")).toBeTruthy();

    const quotaStrategy = screen.getByRole("radio", { name: /剩余额度优先/ });
    fireEvent.click(quotaStrategy);
    expect(quotaStrategy.getAttribute("aria-checked")).toBe("true");

    // Expand collapsible Agent linkage drawer and toggle linkage chip inside 调度方案 header
    fireEvent.click(screen.getByTestId("toggle-linked-agents-btn"));
    const codexChip = screen.getByTestId("plan-link-agent-codex_desktop");
    const beforeBound = codexChip.getAttribute("aria-pressed");
    fireEvent.click(codexChip);
    expect(codexChip.getAttribute("aria-pressed")).not.toBe(beforeBound);

    // Switch back to Agent 接入 via top workspace switcher
    const agentsWorkspaceBtn = screen.getByRole("radio", { name: /Agent 接入/ });
    fireEvent.click(agentsWorkspaceBtn);
    expect(screen.getByTestId("agents-workspace")).toBeTruthy();
  });

  it("supports confirming quick clear all models and full plan config reset in 调度方案", async () => {
    renderView();

    // Switch to 调度方案 workspace
    fireEvent.click(screen.getByRole("radio", { name: /调度方案/ }));
    expect(await screen.findByTestId("routing-plans-workspace")).toBeTruthy();

    // Ensure at least one model is selected so 清空全部模型 is enabled
    const clearAllModelsBtn = screen.getByTestId("plan-clear-all-models-btn") as HTMLButtonElement;
    if (clearAllModelsBtn.disabled) {
      const modelCards = within(screen.getByTestId("plan-models-panel")).getAllByTestId(
        /^plan-model-card-/
      );
      fireEvent.click(modelCards[0]);
    }
    expect(clearAllModelsBtn.disabled).toBe(false);

    // Click 清空全部模型 -> opens confirm dialog -> confirm clears all models in plan
    fireEvent.click(clearAllModelsBtn);
    const confirmModelsBtn = screen.getByRole("button", { name: "确认清空全部模型" });
    fireEvent.click(confirmModelsBtn);
    await waitFor(() => {
      expect(
        (screen.getByTestId("plan-clear-all-models-btn") as HTMLButtonElement).disabled
      ).toBe(true);
    });

    // Switch to 账号调度, change strategy to 剩余额度优先, then click 清空配置 -> confirm resets back to order
    fireEvent.click(screen.getByRole("radio", { name: /账号调度/ }));
    const quotaStrategy = screen.getByRole("radio", { name: /剩余额度优先/ });
    fireEvent.click(quotaStrategy);
    expect(quotaStrategy.getAttribute("aria-checked")).toBe("true");

    fireEvent.click(screen.getByTestId("plan-clear-all-config-btn"));
    const confirmAllBtn = screen.getByRole("button", { name: "确认清空配置" });
    fireEvent.click(confirmAllBtn);
    await waitFor(() => {
      expect(quotaStrategy.getAttribute("aria-checked")).toBe("false");
    });

    // Verify wrapping source switcher and compact agent avatar stack exist
    expect(screen.getByTestId("plan-source-switcher")).toBeTruthy();
    expect(screen.getByTestId("plan-header-agent-avatars")).toBeTruthy();
  });
});
