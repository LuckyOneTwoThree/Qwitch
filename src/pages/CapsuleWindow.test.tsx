// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { CapsuleWindow } from "./CapsuleWindow";
import { formatTime } from "../i18n";
import type { CockpitSnapshot } from "../types/qwitch";

const apiMocks = vi.hoisted(() => ({
  cockpitPauseAgent: vi.fn(),
  cockpitResumeAgent: vi.fn(),
  cockpitQuickSwitch: vi.fn(),
  cockpitClearOverride: vi.fn(),
  cockpitDismissAlert: vi.fn(),
  cockpitSelectPlan: vi.fn(),
  cockpitToggleGateway: vi.fn(),
  capsuleSetMode: vi.fn(),
  capsuleHide: vi.fn(),
  capsuleSetExcludeCapture: vi.fn(),
  capsuleSetPinned: vi.fn(),
  capsuleOpenMainTarget: vi.fn(),
}));

vi.mock("../components/cockpit/cockpitApi", async (orig) => {
  const mod = await orig<typeof import("../components/cockpit/cockpitApi")>();
  return {
    ...mod,
    cockpitPauseAgent: apiMocks.cockpitPauseAgent,
    cockpitResumeAgent: apiMocks.cockpitResumeAgent,
    cockpitQuickSwitch: apiMocks.cockpitQuickSwitch,
    cockpitClearOverride: apiMocks.cockpitClearOverride,
    cockpitDismissAlert: apiMocks.cockpitDismissAlert,
    cockpitSelectPlan: apiMocks.cockpitSelectPlan,
    cockpitToggleGateway: apiMocks.cockpitToggleGateway,
    capsuleSetMode: apiMocks.capsuleSetMode,
    capsuleHide: apiMocks.capsuleHide,
    capsuleSetExcludeCapture: apiMocks.capsuleSetExcludeCapture,
    capsuleSetPinned: apiMocks.capsuleSetPinned,
    capsuleOpenMainTarget: apiMocks.capsuleOpenMainTarget,
  };
});

function singleAgentSnapshot(): CockpitSnapshot {
  return {
    healthLevel: "warn",
    gatewayRunning: true,
    gatewayPort: 8187,
    connectedAgents: [
      {
        agentId: "claude_code",
        agentName: "Claude Code",
        status: "in_flight",
        paused: false,
        inFlightCount: 1,
        mountedPoolIds: ["pool-1"],
        activePoolId: "pool-1",
        activePoolName: "Coding",
        activeModelId: "gpt-5",
        activeAccountId: "acc-1",
        activeAccountLabel: "Primary-A1",
        activeToolId: "trae_cn",
        activeQuotaText: "18% (18/100)",
        activeRemainingPercent: 18,
        activeHasTotal: true,
        lastActiveMs: Date.now(),
        lastOutputTps: 68,
        lastTtftMs: 1200,
      },
    ],
    selectedPoolId: "pool-1",
    availablePlans: [
      {
        poolId: "pool-1",
        poolName: "Coding",
        enabled: true,
        hasInFlight: true,
        lastTrafficMs: Date.now(),
      },
    ],
    bottleneck: {
      poolId: "pool-1",
      poolName: "Coding",
      modelId: "gpt-5",
      accountId: "acc-1",
      toolId: "trae_cn",
      accountLabel: "Primary-A1",
      bucketKey: "daily",
      bucketLabel: "Daily",
      hasTotal: true,
      remainingPercent: 18,
      quotaText: "18% (18/100)",
      resetAt: "2026-12-22T00:00:00Z",
      fetchedAt: "2026-12-21T04:00:00Z",
      consecutiveFailures: 0,
      cooldownUntilMs: null,
      sameModelAlternatives: [
        {
          accountId: "acc-2",
          toolId: "trae_cn",
          label: "Backup-A2",
          tier: "t2_backup",
          hasTotal: true,
          remainingPercent: 85,
          quotaText: "85% (85/100)",
          resetAt: null,
        },
      ],
    },
    activeOverrides: [
      {
        poolId: "pool-1",
        modelId: "claude-sonnet",
        pinnedAccountId: "acc-2",
        pinnedAccountLabel: "Backup-A2",
        pinnedToolId: "trae_cn",
        previousAccountId: "acc-1",
        previousAccountLabel: "Primary-A1",
        pinnedAtMs: Date.now(),
        previousRecovered: true,
        recoveryReason: "window_elapsed",
        effective: true,
      },
    ],
    inFlightRequests: [
      {
        requestId: "req-1",
        agentId: "claude_code",
        agentName: "Claude Code",
        poolId: "pool-1",
        model: "gpt-5",
        accountId: "acc-1",
        accountLabel: "Primary-A1",
        toolId: "trae_cn",
        startedAtMs: Date.now(),
      },
    ],
    pausedAgents: [],
    miniAccounts: [
      {
        accountId: "acc-1",
        toolId: "trae_cn",
        label: "Primary-A1",
        status: "active",
        hasTotal: true,
        remainingPercent: 18,
        quotaText: "18% (18/100)",
        resetAt: null,
        fetchedAt: null,
        claimStatus: "claimed",
        poolIds: ["pool-1"],
      },
      {
        accountId: "acc-lobster",
        toolId: "lobsterai",
        label: "Lobster-Balance",
        status: "active",
        hasTotal: false,
        remainingPercent: null,
        quotaText: "4200 pts",
        resetAt: null,
        fetchedAt: null,
        claimStatus: "available",
        poolIds: ["pool-1"],
      },
      {
        accountId: "acc-other-plan",
        toolId: "trae_cn",
        label: "OtherPlan-Acc",
        status: "active",
        hasTotal: true,
        remainingPercent: 90,
        quotaText: "90%",
        resetAt: null,
        fetchedAt: null,
        claimStatus: "claimed",
        poolIds: ["pool-2"],
      },
    ],
    activeAlerts: [],
    generatedAtMs: Date.now(),
  };
}

function multiAgentSnapshot(): CockpitSnapshot {
  const base = singleAgentSnapshot();
  return {
    ...base,
    connectedAgents: [
      ...base.connectedAgents!,
      {
        agentId: "opencode",
        agentName: "OpenCode",
        status: "in_flight",
        paused: false,
        inFlightCount: 2,
        mountedPoolIds: ["pool-2"],
        activePoolId: "pool-2",
        activePoolName: "Reasoning",
        activeModelId: "claude-sonnet",
        activeAccountId: "acc-other-plan",
        activeAccountLabel: "OtherPlan-Acc",
        activeToolId: "trae_cn",
        activeQuotaText: "90%",
        activeRemainingPercent: 90,
        activeHasTotal: true,
        lastActiveMs: Date.now(),
        lastOutputTps: 94,
        lastTtftMs: 800,
      },
    ],
  };
}

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe("CapsuleWindow", () => {
  it("expands directly from edge handle on click and collapses back to remembered edge", () => {
    const onModeChange = vi.fn();
    render(
      <CapsuleWindow
        initialSnapshot={singleAgentSnapshot()}
        initialMode="docked_left"
        previewMode
        onModeChange={onModeChange}
      />
    );

    const handle = screen.getByRole("button", { name: /展开网关驾驶舱/i });
    fireEvent.pointerDown(handle, { screenX: 10, screenY: 200 });
    fireEvent.pointerUp(handle, { screenX: 10, screenY: 200 });

    expect(onModeChange).toHaveBeenCalledWith("expanded");
    expect(screen.getByText(/运行中 :8187/)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: /收起至边缘/i }));
    expect(onModeChange).toHaveBeenLastCalledWith("docked_left");
  });

  it("toggles gateway start and stop directly inside cockpit without jumping to main window", async () => {
    const onOpenMainPreview = vi.fn();
    const stoppedSnap = { ...singleAgentSnapshot(), gatewayRunning: false };
    const runningSnap = { ...singleAgentSnapshot(), gatewayRunning: true };
    apiMocks.cockpitToggleGateway
      .mockResolvedValueOnce(runningSnap)
      .mockResolvedValueOnce(stoppedSnap);

    const { unmount } = render(
      <CapsuleWindow initialSnapshot={stoppedSnap} initialMode="docked_right" previewMode />
    );
    expect(screen.getByRole("button", { name: /展开网关驾驶舱/i }).getAttribute("title")).toBe(
      "网关未启动"
    );
    unmount();

    render(
      <CapsuleWindow
        initialSnapshot={stoppedSnap}
        initialMode="expanded"
        previewMode
        onOpenMainPreview={onOpenMainPreview}
      />
    );
    fireEvent.click(screen.getByRole("button", { name: "启动网关" }));
    await waitFor(() => expect(apiMocks.cockpitToggleGateway).toHaveBeenCalledTimes(1));
    expect(onOpenMainPreview).not.toHaveBeenCalled();
    expect(await screen.findByText("网关已启动 :8187")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "停止网关" }));
    await waitFor(() => expect(apiMocks.cockpitToggleGateway).toHaveBeenCalledTimes(2));
    expect(onOpenMainPreview).not.toHaveBeenCalled();
    expect(await screen.findByText("网关已停止")).toBeTruthy();
  });

  it("shows empty state CTA when no agents are connected", async () => {
    const onOpenMainPreview = vi.fn();
    const snap = { ...singleAgentSnapshot(), connectedAgents: [] };
    render(
      <CapsuleWindow
        initialSnapshot={snap}
        initialMode="expanded"
        previewMode
        onOpenMainPreview={onOpenMainPreview}
      />
    );

    expect(screen.getByText("尚未接入 Agent")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "去接入 Agent" }));
    await waitFor(() => expect(onOpenMainPreview).toHaveBeenCalledWith({ nav: "agents" }));
  });

  it("defaults to All overview when multiple agents are concurrently in-flight and switches focus on click", async () => {
    const snap = multiAgentSnapshot();
    apiMocks.cockpitSelectPlan.mockResolvedValue({ ...snap, selectedPoolId: "pool-2" });
    render(<CapsuleWindow initialSnapshot={snap} initialMode="expanded" previewMode />);

    expect(screen.getByRole("button", { name: "全部 (2)" }).getAttribute("aria-pressed")).toBe(
      "true"
    );
    expect(screen.getAllByText("Claude Code").length).toBeGreaterThanOrEqual(2);
    expect(screen.getAllByText("OpenCode").length).toBeGreaterThanOrEqual(2);
    expect(screen.getByText("68 tok/s")).toBeTruthy();
    expect(screen.getByText("94 tok/s")).toBeTruthy();

    // Clicking OpenCode chip focuses it and selects its pool + agent context
    fireEvent.click(screen.getAllByRole("button", { name: /OpenCode/ })[0]);
    await waitFor(() =>
      expect(apiMocks.cockpitSelectPlan).toHaveBeenCalledWith("pool-2", "opencode")
    );
    expect(screen.getByText("当前出口")).toBeTruthy();
  });

  it("renders target agent precomputed bottleneck synchronously before cockpitSelectPlan resolves", () => {
    const base = multiAgentSnapshot();
    const snap: CockpitSnapshot = {
      ...base,
      connectedAgents: [
        base.connectedAgents![0],
        {
          ...base.connectedAgents![1],
          bottleneck: {
            poolId: "pool-2",
            poolName: "Reasoning",
            modelId: "claude-sonnet",
            accountId: "acc-other-plan",
            toolId: "trae_cn",
            accountLabel: "OtherPlan-Acc",
            bucketKey: "daily",
            bucketLabel: "Daily",
            hasTotal: true,
            remainingPercent: 90,
            quotaText: "90% (90/100)",
            resetAt: "2026-12-22T02:00:00Z",
            fetchedAt: "2026-12-21T05:00:00Z",
            consecutiveFailures: 0,
            cooldownUntilMs: null,
            sameModelAlternatives: [
              {
                accountId: "acc-pool2-alt",
                toolId: "trae_cn",
                label: "Pool2-Alt",
                tier: "t2_backup",
                hasTotal: true,
                remainingPercent: 72,
                quotaText: "72% (72/100)",
                resetAt: null,
              },
            ],
          },
        },
      ],
    };
    // Keep cockpitSelectPlan pending so assertions strictly verify frame-0 rendering.
    apiMocks.cockpitSelectPlan.mockReturnValue(new Promise(() => {}));
    render(<CapsuleWindow initialSnapshot={snap} initialMode="expanded" previewMode />);

    fireEvent.click(screen.getAllByRole("button", { name: /OpenCode/ })[0]);

    expect(apiMocks.cockpitSelectPlan).toHaveBeenCalledWith("pool-2", "opencode");
    expect(screen.getByText("当前出口")).toBeTruthy();
    expect(screen.getByText("OtherPlan-Acc")).toBeTruthy();
    expect(screen.getByRole("progressbar").getAttribute("aria-valuenow")).toBe("90");
    expect(screen.getByRole("button", { name: /Pool2-Alt/ })).toBeTruthy();
  });

  it("supports pause, resume, quick switch, and switch back actions for focused agent", async () => {
    const snap = singleAgentSnapshot();
    const pausedSnap: CockpitSnapshot = {
      ...snap,
      pausedAgents: ["claude_code"],
      connectedAgents: [
        { ...snap.connectedAgents![0], status: "paused", paused: true, inFlightCount: 0 },
      ],
    };
    apiMocks.cockpitPauseAgent.mockResolvedValue(pausedSnap);
    apiMocks.cockpitResumeAgent.mockResolvedValue(snap);
    apiMocks.cockpitQuickSwitch.mockResolvedValue(snap);
    apiMocks.cockpitClearOverride.mockResolvedValue({ ...snap, activeOverrides: [] });

    render(<CapsuleWindow initialSnapshot={snap} initialMode="expanded" previewMode />);

    fireEvent.click(screen.getByRole("button", { name: "暂停" }));
    await waitFor(() => expect(apiMocks.cockpitPauseAgent).toHaveBeenCalledWith("claude_code"));

    fireEvent.click(await screen.findByRole("button", { name: "恢复放行" }));
    await waitFor(() => expect(apiMocks.cockpitResumeAgent).toHaveBeenCalledWith("claude_code"));

    expect(screen.getByText("18%")).toBeTruthy();
    expect(screen.getByText("18 / 100")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: /Backup-A2/ }));
    await waitFor(() =>
      expect(apiMocks.cockpitQuickSwitch).toHaveBeenCalledWith({
        poolId: "pool-1",
        modelId: "gpt-5",
        targetAccountId: "acc-2",
        previousAccountId: "acc-1",
      })
    );
    expect(await screen.findByText("已切换至 Backup-A2")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "恢复默认" }));
    await waitFor(() =>
      expect(apiMocks.cockpitClearOverride).toHaveBeenCalledWith({
        poolId: "pool-1",
        modelId: "claude-sonnet",
      })
    );
    expect(await screen.findByText("已恢复默认调度规则")).toBeTruthy();
  });

  it("merges active hero override into hero card with plain-language hint and no duplicate banner", async () => {
    const base = singleAgentSnapshot();
    const heroOverrideSnap: CockpitSnapshot = {
      ...base,
      activeOverrides: [
        {
          poolId: "pool-1",
          modelId: "gpt-5",
          pinnedAccountId: "acc-1",
          pinnedAccountLabel: "Primary-A1",
          pinnedToolId: "trae_cn",
          previousAccountId: "acc-2",
          previousAccountLabel: "Backup-A2",
          pinnedAtMs: Date.now(),
          previousRecovered: false,
          effective: true,
        },
      ],
    };
    apiMocks.cockpitClearOverride.mockResolvedValue({
      ...heroOverrideSnap,
      activeOverrides: [],
    });

    render(
      <CapsuleWindow initialSnapshot={heroOverrideSnap} initialMode="expanded" previewMode />
    );

    expect(screen.getAllByText("临时指定")).toHaveLength(1);
    expect(screen.getByText(/仅本次运行优先使用/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "恢复默认" }));
    await waitFor(() =>
      expect(apiMocks.cockpitClearOverride).toHaveBeenCalledWith({
        poolId: "pool-1",
        modelId: "gpt-5",
      })
    );
  });

  it("collapses other plan accounts by default, expands into compact rows without extra progress bars, and excludes other plans", async () => {
    const onOpenMainPreview = vi.fn();
    const base = singleAgentSnapshot();
    const snap: CockpitSnapshot = {
      ...base,
      miniAccounts: [
        ...base.miniAccounts,
        {
          accountId: "acc-trae-backup",
          toolId: "trae_cn",
          label: "Backup-A2",
          status: "active",
          hasTotal: true,
          remainingPercent: 85,
          quotaText: "85%",
          resetAt: null,
          fetchedAt: null,
          claimStatus: "claimed",
          poolIds: ["pool-1"],
        },
        {
          accountId: "acc-unpooled-empty",
          toolId: "trae_cn",
          label: "Unpooled-Empty-Acc",
          status: "active",
          hasTotal: true,
          remainingPercent: 50,
          quotaText: "50%",
          resetAt: null,
          fetchedAt: null,
          claimStatus: "claimed",
          poolIds: [],
        },
        {
          accountId: "acc-unpooled-missing",
          toolId: "trae_cn",
          label: "Unpooled-Missing-Acc",
          status: "active",
          hasTotal: true,
          remainingPercent: 60,
          quotaText: "60%",
          resetAt: null,
          fetchedAt: null,
          claimStatus: "claimed",
          poolIds: undefined,
        },
      ],
    };
    render(
      <CapsuleWindow
        initialSnapshot={snap}
        initialMode="expanded"
        previewMode
        onOpenMainPreview={onOpenMainPreview}
      />
    );

    // Collapsed by default: only the Hero Card has a progressbar, Lobster-Balance is tucked away,
    // and provider icon stack summary is shown.
    expect(screen.getAllByRole("progressbar")).toHaveLength(1);
    expect(screen.getByTestId("scoped-provider-icon-stack")).toBeTruthy();
    expect(screen.queryByText("4200 pts")).toBeNull();
    expect(screen.queryByText("OtherPlan-Acc")).toBeNull();
    expect(screen.queryByText("Unpooled-Empty-Acc")).toBeNull();
    expect(screen.queryByText("Unpooled-Missing-Acc")).toBeNull();

    // Expand compact summary row.
    const toggle = screen.getByRole("button", { name: /本方案其他账号/ });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");

    // Still only 1 progressbar (no bars on compact rows), accounts grouped by provider,
    // OtherPlan-Acc and unpooled accounts strictly excluded.
    expect(screen.getAllByRole("progressbar")).toHaveLength(1);
    const lobsterGroup = screen.getByTestId("scoped-account-group-lobsterai");
    const traeGroup = screen.getByTestId("scoped-account-group-trae_cn");
    expect(lobsterGroup.textContent).toContain("Lobster-Balance");
    expect(lobsterGroup.textContent).toContain("4200 pts");
    expect(traeGroup.textContent).toContain("Backup-A2");
    expect(traeGroup.textContent).toContain("85%");
    expect(traeGroup.textContent).not.toContain("OtherPlan-Acc");
    expect(screen.queryByText("OtherPlan-Acc")).toBeNull();
    expect(screen.queryByText("Unpooled-Empty-Acc")).toBeNull();
    expect(screen.queryByText("Unpooled-Missing-Acc")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "可领" }));
    await waitFor(() => expect(onOpenMainPreview).toHaveBeenCalledWith({ nav: "all" }));
  });

  it("hides other plan accounts section when focused agent has no activePoolId even if snapshot has selectedPoolId", () => {
    const base = singleAgentSnapshot();
    const snap: CockpitSnapshot = {
      ...base,
      selectedPoolId: "pool-1",
      connectedAgents: [
        {
          ...base.connectedAgents![0],
          activePoolId: null,
          activePoolName: null,
        },
      ],
    };
    render(<CapsuleWindow initialSnapshot={snap} initialMode="expanded" previewMode />);

    expect(screen.queryByRole("button", { name: /本方案其他账号/ })).toBeNull();
    expect(screen.queryByText("Lobster-Balance")).toBeNull();
    expect(screen.queryByText("OtherPlan-Acc")).toBeNull();
  });

  it("prevents default webview context menu on drawer root", () => {
    const { container } = render(
      <CapsuleWindow initialSnapshot={singleAgentSnapshot()} initialMode="expanded" previewMode />
    );
    const root = container.firstElementChild as HTMLElement;
    const event = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
    root.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  });

  it("shows first-use tip when requested and dismisses it persistently", () => {
    render(
      <CapsuleWindow
        initialSnapshot={singleAgentSnapshot()}
        initialMode="expanded"
        previewMode
        showFirstUseTip
      />
    );
    const tip = screen.getByTestId("cockpit-first-use-tip");
    expect(tip.textContent).toContain("贴边图标可拖拽");
    fireEvent.click(screen.getByRole("button", { name: "关闭提示" }));
    expect(screen.queryByTestId("cockpit-first-use-tip")).toBeNull();
  });

  it("does not expand on hover, only on click, and shows speed and timestamps in hero card", () => {
    vi.useFakeTimers();
    const onModeChange = vi.fn();
    try {
      const { unmount } = render(
        <CapsuleWindow
          initialSnapshot={singleAgentSnapshot()}
          initialMode="docked_right"
          previewMode
          onModeChange={onModeChange}
        />
      );

      const handle = screen.getByRole("button", { name: /展开网关驾驶舱/i });
      fireEvent.pointerEnter(handle);
      fireEvent.mouseEnter(handle);
      vi.advanceTimersByTime(1000);
      expect(onModeChange).not.toHaveBeenCalled();

      fireEvent.pointerDown(handle, { screenX: 100, screenY: 300 });
      fireEvent.pointerUp(handle, { screenX: 100, screenY: 300 });
      expect(onModeChange).toHaveBeenCalledWith("expanded");
      unmount();
    } finally {
      vi.useRealTimers();
    }

    render(
      <CapsuleWindow
        initialSnapshot={singleAgentSnapshot()}
        initialMode="expanded"
        previewMode
      />
    );

    expect(screen.getByText("实测速度")).toBeTruthy();
    expect(screen.getByText("68 tok/s")).toBeTruthy();
    expect(screen.getByText(/首字 1\.2s/)).toBeTruthy();
    expect(screen.getByText(/数据时间：/)).toBeTruthy();
    expect(screen.getByText(/重置：/)).toBeTruthy();
  });

  it("keeps click-to-expand working after a drag that never receives pointerUp", () => {
    const onModeChange = vi.fn();
    render(
      <CapsuleWindow
        initialSnapshot={singleAgentSnapshot()}
        initialMode="docked_right"
        previewMode
        onModeChange={onModeChange}
      />
    );

    const handle = screen.getByRole("button", { name: /展开网关驾驶舱/i });
    // Use MouseEvent because jsdom lacks PointerEvent (bare Event strips screenX/screenY).
    fireEvent(
      handle,
      new MouseEvent("pointerdown", { screenX: 100, screenY: 300, bubbles: true })
    );
    fireEvent(
      handle,
      new MouseEvent("pointermove", { screenX: 100, screenY: 340, buttons: 1, bubbles: true })
    );
    expect(handle.className).toContain("capsule-edge-tab-dragging");
    expect(handle.className).toContain("rounded-full");
    // No pointerUp fired (mirrors OS startDragging() stealing pointerUp); subsequent click still works.
    fireEvent.pointerDown(handle, { screenX: 100, screenY: 340 });
    fireEvent.pointerUp(handle, { screenX: 100, screenY: 340 });
    expect(onModeChange).toHaveBeenCalledWith("expanded");
  });

  it("shows placeholder in speed strip when agent has no measured speed yet", () => {
    const base = singleAgentSnapshot();
    const noSpeedSnap: CockpitSnapshot = {
      ...base,
      connectedAgents: [
        { ...base.connectedAgents![0], lastOutputTps: null, lastTtftMs: null },
      ],
    };
    render(
      <CapsuleWindow initialSnapshot={noSpeedSnap} initialMode="expanded" previewMode />
    );

    expect(screen.getByText("实测速度")).toBeTruthy();
    expect(screen.getByText("-- tok/s")).toBeTruthy();
  });

  it("keeps handle role mounted on edge click without swapping to drawer DOM", () => {
    const onModeChange = vi.fn();
    render(
      <CapsuleWindow
        initialSnapshot={singleAgentSnapshot()}
        windowRole="handle"
        initialDockSide="right"
        previewMode
        onModeChange={onModeChange}
      />
    );

    const handle = screen.getByRole("button", { name: /展开网关驾驶舱/i });
    fireEvent.pointerDown(handle, { screenX: 100, screenY: 300 });
    fireEvent.pointerUp(handle, { screenX: 100, screenY: 300 });
    expect(onModeChange).toHaveBeenCalledWith("expanded");
    expect(screen.getByRole("button", { name: /展开网关驾驶舱/i })).toBeTruthy();
    expect(screen.queryByText("实测速度")).toBeNull();
  });

  it("mounts drawer role pre-warmed in closed state and collapses without unmounting", () => {
    const onModeChange = vi.fn();
    const { container } = render(
      <CapsuleWindow
        initialSnapshot={singleAgentSnapshot()}
        windowRole="drawer"
        initialDockSide="right"
        previewMode
        onModeChange={onModeChange}
      />
    );

    const surface = container.querySelector(".capsule-surface");
    expect(surface).toBeTruthy();
    expect(surface?.className).toContain("capsule-drawer-closed-r");
    expect(surface?.className).toContain("pointer-events-none");
    expect(screen.getByText("实测速度")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: /收起至边缘/i }));
    expect(onModeChange).toHaveBeenCalledWith("docked_right");
    expect(container.querySelector(".capsule-surface")).toBeTruthy();
  });

  it("reveals pinned drawer on startup even when the early mode event is lost", () => {
    const onModeChange = vi.fn();
    const { container, rerender } = render(
      <CapsuleWindow
        initialSnapshot={singleAgentSnapshot()}
        windowRole="drawer"
        initialDockSide="right"
        previewMode
        onModeChange={onModeChange}
      />
    );

    const surface = container.querySelector(".capsule-surface");
    expect(surface?.className).toContain("capsule-drawer-closed-r");

    // 模拟冷启动：后端已按置顶态 show 抽屉窗，异步读到设置后 initialPinned 才变 true
    rerender(
      <CapsuleWindow
        initialSnapshot={singleAgentSnapshot()}
        windowRole="drawer"
        initialDockSide="right"
        initialPinned
        previewMode
        onModeChange={onModeChange}
      />
    );

    const revealed = container.querySelector(".capsule-surface");
    expect(revealed?.className).toContain("capsule-drawer-open");
    expect(revealed?.className).not.toContain("capsule-drawer-closed-r");
    expect(revealed?.className).not.toContain("pointer-events-none");
    expect(onModeChange).not.toHaveBeenCalled();
  });

  it("omits CSS slide classes in nativeAnim drawer mode and collapses immediately", () => {
    const onModeChange = vi.fn();
    const { container } = render(
      <CapsuleWindow
        initialSnapshot={singleAgentSnapshot()}
        windowRole="drawer"
        initialDockSide="right"
        nativeAnim
        previewMode
        onModeChange={onModeChange}
      />
    );

    const surface = container.querySelector(".capsule-surface");
    expect(surface).toBeTruthy();
    expect(surface?.className).not.toContain("capsule-drawer-motion");
    expect(surface?.className).not.toContain("capsule-drawer-closed-r");

    fireEvent.keyDown(window, { key: "Escape" });
    expect(onModeChange).toHaveBeenCalledWith("docked_right");
  });

  it("supports left-docked drawer closed state and ignores accidental clicks on outer 6px padding", () => {
    const onModeChange = vi.fn();
    const { container } = render(
      <CapsuleWindow
        initialSnapshot={singleAgentSnapshot()}
        windowRole="drawer"
        initialDockSide="left"
        previewMode
        onModeChange={onModeChange}
      />
    );

    const surface = container.querySelector(".capsule-surface");
    expect(surface?.className).toContain("capsule-drawer-closed-l");
    fireEvent.click(surface!.parentElement!);
    expect(onModeChange).not.toHaveBeenCalled();
  });

  it("displays and dismisses inline error banner when an action fails", async () => {
    apiMocks.cockpitToggleGateway.mockRejectedValueOnce(new Error("ERR_BACKGROUND_TASK_FAILED|boom"));
    render(
      <CapsuleWindow initialSnapshot={singleAgentSnapshot()} initialMode="expanded" previewMode />
    );

    fireEvent.click(screen.getByRole("button", { name: /停止网关/i }));
    const alert = await screen.findByRole("alert");
    expect(alert).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: /关闭/i }));
    await waitFor(() => {
      expect(screen.queryByRole("alert")).toBeNull();
    });
  });

  it("pins panel to block Escape and backdrop collapse while keeping explicit collapse button working", async () => {
    const onModeChange = vi.fn();
    apiMocks.capsuleSetPinned.mockResolvedValueOnce(null);
    const { container } = render(
      <CapsuleWindow
        initialSnapshot={singleAgentSnapshot()}
        windowRole="drawer"
        initialDockSide="right"
        initialPinned={false}
        previewMode
        onModeChange={onModeChange}
      />
    );

    const pinBtn = screen.getByRole("button", { name: /固定面板/i });
    fireEvent.click(pinBtn);
    await waitFor(() => {
      expect(apiMocks.capsuleSetPinned).toHaveBeenCalledWith(true);
    });
    expect(screen.getByRole("button", { name: /取消固定/i }).getAttribute("aria-pressed")).toBe(
      "true"
    );

    const surface = container.querySelector(".capsule-surface");
    fireEvent.keyDown(window, { key: "Escape" });
    fireEvent.click(surface!.parentElement!);
    expect(onModeChange).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: /收起至边缘/i }));
    expect(onModeChange).toHaveBeenCalledWith("docked_right");
  });

  it("defaults to All overview without redundant rail chips when all agents are idle/offline", () => {
    const base = multiAgentSnapshot();
    const idleSnap: CockpitSnapshot = {
      ...base,
      inFlightRequests: [],
      connectedAgents: base.connectedAgents!.map((a) => ({
        ...a,
        status: "idle" as const,
        inFlightCount: 0,
        clientRunning: false,
      })),
    };
    render(<CapsuleWindow initialSnapshot={idleSnap} initialMode="expanded" previewMode />);

    expect(screen.queryByRole("button", { name: /^全部 \(/ })).toBeNull();
    expect(screen.getByText("Claude Code")).toBeTruthy();
    expect(screen.getByText("OpenCode")).toBeTruthy();
    expect(screen.queryByText(/未启动的 Agent/)).toBeNull();
  });

  it("focuses the sole running agent, hides offline rail chips, and collapses offline agents in All view", () => {
    const base = multiAgentSnapshot();
    const snap: CockpitSnapshot = {
      ...base,
      inFlightRequests: [],
      connectedAgents: [
        {
          ...base.connectedAgents![0],
          status: "idle",
          inFlightCount: 0,
          clientRunning: true,
        },
        {
          ...base.connectedAgents![1],
          status: "idle",
          inFlightCount: 0,
          clientRunning: false,
        },
      ],
    };
    render(<CapsuleWindow initialSnapshot={snap} initialMode="expanded" previewMode />);

    expect(screen.getByText("当前出口")).toBeTruthy();
    expect(screen.getByText("运行中")).toBeTruthy();
    expect(screen.getByRole("button", { name: /Claude Code/ })).toBeTruthy();
    expect(screen.queryByRole("button", { name: /OpenCode/ })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "全部 (2)" }));
    const toggle = screen.getByRole("button", { name: /未启动的 Agent \(1\)/ });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(screen.queryByText("OpenCode")).toBeNull();

    fireEvent.click(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(screen.getByText("OpenCode")).toBeTruthy();
  });

  it("auto-focuses the sole in-flight agent when multiple agents are running", () => {
    const base = multiAgentSnapshot();
    const snap: CockpitSnapshot = {
      ...base,
      connectedAgents: [
        {
          ...base.connectedAgents![0],
          status: "in_flight",
          inFlightCount: 1,
          clientRunning: true,
        },
        {
          ...base.connectedAgents![1],
          status: "idle",
          inFlightCount: 0,
          clientRunning: true,
        },
      ],
    };
    render(<CapsuleWindow initialSnapshot={snap} initialMode="expanded" previewMode />);

    expect(screen.getByText("当前出口")).toBeTruthy();
    expect(screen.getByRole("button", { name: /Claude Code/ }).getAttribute("aria-pressed")).toBe(
      "true"
    );
    expect(screen.getByRole("button", { name: /OpenCode/ }).getAttribute("aria-pressed")).toBe(
      "false"
    );
  });

  it("does not fall back to global bottleneck when focused agent has no active pool", () => {
    const base = singleAgentSnapshot();
    const snap: CockpitSnapshot = {
      ...base,
      connectedAgents: [
        {
          ...base.connectedAgents![0],
          activePoolId: null,
          activePoolName: null,
          activeAccountId: null,
          activeAccountLabel: null,
          bottleneck: null,
          status: "idle",
          inFlightCount: 0,
          clientRunning: true,
        },
      ],
      bottleneck: {
        ...base.bottleneck!,
        poolId: "pool-other",
        poolName: "Other Plan",
        accountId: "acc-other",
        accountLabel: "Other-Plan-Account",
      },
    };
    render(<CapsuleWindow initialSnapshot={snap} initialMode="expanded" previewMode />);

    expect(screen.queryByText("Other-Plan-Account")).toBeNull();
  });

  it("renders reset and fetched timestamps from focused agent bottleneck instead of global bottleneck", () => {
    const base = singleAgentSnapshot();
    const globalReset = "2026-12-22T01:11:00Z";
    const globalFetched = "2026-12-21T02:22:00Z";
    const agentReset = "2026-12-22T09:44:00Z";
    const agentFetched = "2026-12-21T08:33:00Z";
    const fmt = (iso: string) =>
      formatTime(iso, { hour: "2-digit", minute: "2-digit" });

    const snap: CockpitSnapshot = {
      ...base,
      bottleneck: {
        ...base.bottleneck!,
        poolId: "pool-other",
        accountId: "acc-global",
        accountLabel: "Global-Acc",
        resetAt: globalReset,
        fetchedAt: globalFetched,
      },
      connectedAgents: [
        {
          ...base.connectedAgents![0],
          bottleneck: {
            ...base.bottleneck!,
            poolId: "pool-1",
            accountId: "acc-agent",
            accountLabel: "Agent-Acc",
            resetAt: agentReset,
            fetchedAt: agentFetched,
          },
        },
      ],
    };
    render(<CapsuleWindow initialSnapshot={snap} initialMode="expanded" previewMode />);

    expect(screen.getByText("Agent-Acc")).toBeTruthy();
    expect(screen.getByText(new RegExp(fmt(agentReset)))).toBeTruthy();
    expect(screen.getByText(new RegExp(fmt(agentFetched)))).toBeTruthy();
    expect(screen.queryByText(new RegExp(fmt(globalReset)))).toBeNull();
    expect(screen.queryByText(new RegExp(fmt(globalFetched)))).toBeNull();
  });

  it("re-triggers cockpitSelectPlan after switching to All and back to an agent", async () => {
    const base = multiAgentSnapshot();
    const snap: CockpitSnapshot = {
      ...base,
      connectedAgents: [
        {
          ...base.connectedAgents![0],
          status: "idle",
          inFlightCount: 0,
          clientRunning: true,
        },
        {
          ...base.connectedAgents![1],
          status: "idle",
          inFlightCount: 0,
          clientRunning: true,
        },
      ],
    };
    apiMocks.cockpitSelectPlan.mockImplementation(async (poolId: string | null, agentId?: string) => ({
      ...snap,
      selectedPoolId: poolId,
      selectedAgentId: agentId ?? null,
    }));
    apiMocks.cockpitSelectPlan.mockClear();

    render(<CapsuleWindow initialSnapshot={snap} initialMode="expanded" previewMode />);

    const claudeChip = () =>
      screen
        .getAllByRole("button", { name: /Claude Code/ })
        .find((el) => el.hasAttribute("aria-pressed"))!;

    fireEvent.click(claudeChip());
    await waitFor(() => {
      expect(apiMocks.cockpitSelectPlan).toHaveBeenCalledTimes(1);
      expect(apiMocks.cockpitSelectPlan).toHaveBeenLastCalledWith("pool-1", "claude_code");
    });

    fireEvent.click(screen.getByRole("button", { name: "全部 (2)" }));
    fireEvent.click(claudeChip());
    await waitFor(() => {
      expect(apiMocks.cockpitSelectPlan).toHaveBeenCalledTimes(2);
      expect(apiMocks.cockpitSelectPlan).toHaveBeenLastCalledWith("pool-1", "claude_code");
    });
  });

  it("本地化方案名与额度文案中的后端 ERR 码，不泄漏原始码", () => {
    const base = singleAgentSnapshot();
    const snap: CockpitSnapshot = {
      ...base,
      connectedAgents: [
        {
          ...base.connectedAgents![0],
          activePoolName: "ERR_POOL_DEFAULT_PLAN_NAME",
          activeQuotaText: "ERR_POOL_QUOTA_API_KEY",
        },
      ],
      bottleneck: {
        ...base.bottleneck!,
        quotaText: "ERR_POOL_QUOTA_REMAINING|10 积分",
        sameModelAlternatives: [
          {
            ...base.bottleneck!.sameModelAlternatives[0],
            quotaText: "ERR_POOL_QUOTA_NOT_REFRESHED",
          },
        ],
      },
      miniAccounts: [
        {
          ...base.miniAccounts![0],
          quotaText: "ERR_POOL_QUOTA_API_KEY",
        },
      ],
      activeAlerts: [
        {
          id: "al-err",
          kind: "low_quota",
          dedupKey: "low:err",
          poolId: "pool-1",
          modelId: "gpt-5",
          accountId: "acc-1",
          toolId: "trae_cn",
          accountLabel: "Primary-A1",
          bucketLabel: "ERR_POOL_QUOTA_API_KEY",
          remainingPercent: 12,
          quotaText: "ERR_POOL_QUOTA_NOT_REFRESHED",
          createdAtMs: Date.now(),
        },
      ],
    };

    render(<CapsuleWindow initialSnapshot={snap} initialMode="expanded" previewMode />);

    expect(document.body.textContent).not.toContain("ERR_");
    expect(screen.getAllByText(/默认方案/).length).toBeGreaterThan(0);
    expect(screen.getAllByText(/API 密钥/).length).toBeGreaterThan(0);
    expect(screen.getAllByText(/尚未刷新额度/).length).toBeGreaterThan(0);
    expect(screen.getAllByText(/剩余 10 积分/).length).toBeGreaterThan(0);
  });

  it("does not capture pointer on header button clicks or drag in previewMode", () => {
    const win = window as Window & { __TAURI_INTERNALS__?: Record<string, unknown> };
    const prev = win.__TAURI_INTERNALS__;
    win.__TAURI_INTERNALS__ = {};
    const captureSpy = vi.fn();
    const origCapture = HTMLElement.prototype.setPointerCapture;
    HTMLElement.prototype.setPointerCapture = captureSpy;
    try {
      const { rerender } = render(
        <CapsuleWindow initialSnapshot={singleAgentSnapshot()} initialMode="expanded" />
      );
      const pinBtn = screen.getByRole("button", { name: /固定面板/ });
      fireEvent.pointerDown(pinBtn, { button: 0, pointerId: 1, screenX: 100, screenY: 100 });
      expect(captureSpy).not.toHaveBeenCalled();

      // previewMode 下拖拽非按钮区域也不应捕获 pointer 或触发主窗口拖拽
      rerender(
        <CapsuleWindow initialSnapshot={singleAgentSnapshot()} initialMode="expanded" previewMode />
      );
      const header = screen.getByText(/运行中 :8187/).parentElement!;
      fireEvent.pointerDown(header, { button: 0, pointerId: 2, screenX: 100, screenY: 100 });
      expect(captureSpy).not.toHaveBeenCalled();
    } finally {
      HTMLElement.prototype.setPointerCapture = origCapture;
      if (prev === undefined) {
        delete win.__TAURI_INTERNALS__;
      } else {
        win.__TAURI_INTERNALS__ = prev;
      }
    }
  });
});
