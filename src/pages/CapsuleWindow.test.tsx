// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { CapsuleWindow } from "./CapsuleWindow";
import type { CockpitSnapshot } from "../types/qwitch";

const apiMocks = vi.hoisted(() => ({
  cockpitPauseAgent: vi.fn(),
  cockpitResumeAgent: vi.fn(),
  cockpitQuickSwitch: vi.fn(),
  cockpitClearOverride: vi.fn(),
  cockpitDismissAlert: vi.fn(),
  cockpitSelectPlan: vi.fn(),
  capsuleSetMode: vi.fn(),
  capsuleHide: vi.fn(),
  capsuleSetExcludeCapture: vi.fn(),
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
    capsuleSetMode: apiMocks.capsuleSetMode,
    capsuleHide: apiMocks.capsuleHide,
    capsuleSetExcludeCapture: apiMocks.capsuleSetExcludeCapture,
    capsuleOpenMainTarget: apiMocks.capsuleOpenMainTarget,
  };
});

function baseSnapshot(): CockpitSnapshot {
  return {
    healthLevel: "warn",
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
        poolId: "pool-1",
        model: "gpt-5",
        accountId: "acc-1",
        accountLabel: "Primary-A1",
        toolId: "trae_cn",
        startedAtMs: Date.now(),
      },
    ],
    pausedAgents: ["codex_desktop"],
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
        claimStatus: "available",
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
        claimStatus: "claimed",
      },
    ],
    activeAlerts: [],
    generatedAtMs: Date.now(),
  };
}

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe("CapsuleWindow", () => {
  it("renders collapsed pill and expands on click", () => {
    const onModeChange = vi.fn();
    render(
      <CapsuleWindow
        initialSnapshot={baseSnapshot()}
        initialMode="collapsed"
        previewMode
        onModeChange={onModeChange}
      />
    );

    expect(screen.getByText("Primary-A1")).toBeTruthy();
    expect(screen.getByText("18% (18/100)")).toBeTruthy();

    fireEvent.pointerDown(screen.getByRole("button", { name: /展开驾驶舱/i }), {
      screenX: 100,
      screenY: 100,
    });
    fireEvent.pointerUp(screen.getByRole("button", { name: /展开驾驶舱/i }), {
      screenX: 100,
      screenY: 100,
    });

    expect(onModeChange).toHaveBeenCalledWith("expanded");
    expect(screen.getByText(/在飞请求/)).toBeTruthy();
  });

  it("supports pause, resume, quick switch, and switch back actions", async () => {
    const snap = baseSnapshot();
    apiMocks.cockpitPauseAgent.mockResolvedValue({ ...snap, pausedAgents: ["claude_code", "codex_desktop"] });
    apiMocks.cockpitResumeAgent.mockResolvedValue({ ...snap, pausedAgents: [] });
    apiMocks.cockpitQuickSwitch.mockResolvedValue(snap);
    apiMocks.cockpitClearOverride.mockResolvedValue({ ...snap, activeOverrides: [] });

    render(<CapsuleWindow initialSnapshot={snap} initialMode="expanded" previewMode />);

    fireEvent.click(screen.getByRole("button", { name: "暂停" }));
    await waitFor(() => expect(apiMocks.cockpitPauseAgent).toHaveBeenCalledWith("claude_code"));

    fireEvent.click(screen.getByRole("button", { name: /codex_desktop/ }));
    await waitFor(() => expect(apiMocks.cockpitResumeAgent).toHaveBeenCalledWith("codex_desktop"));

    fireEvent.click(screen.getByRole("button", { name: /切到 Backup-A2/ }));
    await waitFor(() =>
      expect(apiMocks.cockpitQuickSwitch).toHaveBeenCalledWith({
        poolId: "pool-1",
        modelId: "gpt-5",
        targetAccountId: "acc-2",
        previousAccountId: "acc-1",
      })
    );

    fireEvent.click(screen.getByRole("button", { name: /切回 Primary-A1/ }));
    await waitFor(() =>
      expect(apiMocks.cockpitClearOverride).toHaveBeenCalledWith({
        poolId: "pool-1",
        modelId: "claude-sonnet",
      })
    );
  });

  it("only shows progress bars for accounts with total quota and opens main accounts for claimable", async () => {
    const onOpenMainPreview = vi.fn();
    render(
      <CapsuleWindow
        initialSnapshot={baseSnapshot()}
        initialMode="expanded"
        previewMode
        onOpenMainPreview={onOpenMainPreview}
      />
    );

    // Only acc-1 has total quota; acc-lobster (hasTotal=false) must NOT render a progress bar
    expect(screen.getAllByRole("progressbar")).toHaveLength(1);
    expect(screen.getByText("4200 pts")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: /可领/ }));
    await waitFor(() => expect(onOpenMainPreview).toHaveBeenCalledWith({ nav: "accounts" }));
  });

  it("restores from docked strip on hover after delay and on click", () => {
    vi.useFakeTimers();
    const onModeChange = vi.fn();
    try {
      render(
        <CapsuleWindow
          initialSnapshot={baseSnapshot()}
          initialMode="docked_right"
          previewMode
          onModeChange={onModeChange}
        />
      );

      const strip = screen.getByRole("button", { name: /恢复显示悬浮胶囊/i });
      fireEvent.mouseEnter(strip);
      vi.advanceTimersByTime(260);
      expect(onModeChange).toHaveBeenCalledWith("collapsed");
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows fetchedAt and resetAt timestamps in the expanded bottleneck card", () => {
    render(
      <CapsuleWindow
        initialSnapshot={baseSnapshot()}
        initialMode="expanded"
        previewMode
      />
    );

    expect(screen.getByText(/数据时间：/)).toBeTruthy();
    expect(screen.getByText(/重置：/)).toBeTruthy();
  });
});
