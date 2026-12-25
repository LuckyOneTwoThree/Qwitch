// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { CockpitSnapshot } from "../../types/qwitch";
import { CockpitActionBanner } from "./CockpitActionBanner";

afterEach(cleanup);

vi.mock("../../context/QwitchContext", () => ({
  useToastActions: () => ({ showToast: vi.fn() }),
}));

const apiMocks = vi.hoisted(() => ({
  cockpitGetSnapshot: vi.fn(),
  cockpitQuickSwitch: vi.fn(),
  cockpitClearOverride: vi.fn(),
  cockpitResumeAgent: vi.fn(),
  cockpitDismissAlert: vi.fn(),
}));

vi.mock("./cockpitApi", () => apiMocks);

function renderBanner(snapshot: CockpitSnapshot) {
  return render(<CockpitActionBanner initialSnapshot={snapshot} />);
}

describe("CockpitActionBanner", () => {
  it("renders nothing when healthy and idle", () => {
    const { container } = renderBanner({
      healthLevel: "ok",
      availablePlans: [],
      activeOverrides: [],
      inFlightRequests: [],
      pausedAgents: [],
      miniAccounts: [],
      activeAlerts: [],
      generatedAtMs: 1,
    });
    expect(container.firstChild).toBeNull();
  });

  it("shows the connected agent display name for paused agents and falls back to raw id", () => {
    const snap: CockpitSnapshot = {
      healthLevel: "idle",
      connectedAgents: [
        {
          agentId: "claude_code",
          agentName: "Claude Code",
          status: "paused",
          paused: true,
          inFlightCount: 0,
          mountedPoolIds: [],
          activeHasTotal: false,
        },
      ],
      availablePlans: [],
      activeOverrides: [],
      inFlightRequests: [],
      pausedAgents: ["claude_code", "unknown_agent"],
      miniAccounts: [],
      activeAlerts: [],
      generatedAtMs: 1,
    };
    renderBanner(snap);
    expect(screen.getByText("已暂停：Claude Code")).toBeTruthy();
    expect(screen.getByText("已暂停：unknown_agent")).toBeTruthy();
  });

  it("renders paused agent, recovered override, and low-quota alert actions", async () => {
    const snap: CockpitSnapshot = {
      healthLevel: "warn",
      availablePlans: [],
      activeOverrides: [
        {
          poolId: "p1",
          modelId: "gpt-5",
          pinnedAccountId: "a2",
          pinnedAccountLabel: "Backup-A2",
          pinnedToolId: "trae_cn",
          previousAccountId: "a1",
          previousAccountLabel: "Main-A1",
          pinnedAtMs: 10,
          previousRecovered: true,
          recoveryReason: "cooldown_ended",
          effective: true,
        },
      ],
      inFlightRequests: [],
      pausedAgents: ["claude_code"],
      miniAccounts: [],
      activeAlerts: [
        {
          id: "al-1",
          kind: "low_quota",
          dedupKey: "low:a1:5h:2026-12-21T08:00:00Z",
          poolId: "p1",
          modelId: "gpt-5",
          accountId: "a1",
          toolId: "trae_cn",
          accountLabel: "Main-A1",
          bucketLabel: "5h",
          remainingPercent: 12,
          quotaText: "12%",
          recommendedAccountId: "a2",
          recommendedAccountLabel: "Backup-A2",
          createdAtMs: 10,
        },
      ],
      generatedAtMs: 10,
    };

    apiMocks.cockpitResumeAgent.mockResolvedValue({ ...snap, pausedAgents: [] });
    apiMocks.cockpitClearOverride.mockResolvedValue({ ...snap, activeOverrides: [] });

    renderBanner(snap);
    expect(screen.getByText(/claude_code/)).toBeTruthy();
    expect(screen.getByText("已锁定：gpt-5 → Backup-A2")).toBeTruthy();
    expect(screen.getByText(/Main-A1.*12%/)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "恢复放行" }));
    await waitFor(() => expect(apiMocks.cockpitResumeAgent).toHaveBeenCalledWith("claude_code"));

    fireEvent.click(screen.getByRole("button", { name: "切回 Main-A1" }));
    await waitFor(() =>
      expect(apiMocks.cockpitClearOverride).toHaveBeenCalledWith({
        poolId: "p1",
        modelId: "gpt-5",
      })
    );
  });

  it("本地化低额度告警中的后端 ERR 码，不泄漏原始码", () => {
    const snap: CockpitSnapshot = {
      healthLevel: "warn",
      availablePlans: [],
      activeOverrides: [],
      inFlightRequests: [],
      pausedAgents: [],
      miniAccounts: [],
      activeAlerts: [
        {
          id: "al-err",
          kind: "low_quota",
          dedupKey: "low:err",
          poolId: "p1",
          modelId: "gpt-5",
          accountId: "a1",
          toolId: "trae_cn",
          accountLabel: "Main-A1",
          bucketLabel: "ERR_POOL_QUOTA_API_KEY",
          remainingPercent: 12,
          quotaText: "ERR_POOL_QUOTA_NOT_REFRESHED",
          createdAtMs: 10,
        },
      ],
      generatedAtMs: 10,
    };

    renderBanner(snap);

    expect(document.body.textContent).not.toContain("ERR_");
    expect(screen.getByText(/Main-A1.*API 密钥.*尚未刷新额度/)).toBeTruthy();
  });
});
