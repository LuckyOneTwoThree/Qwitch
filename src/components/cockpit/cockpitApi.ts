import { invoke } from "@tauri-apps/api/core";
import type { CockpitSnapshot } from "../../types/qwitch";

const isTauri = () => typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

let mockSnapshot: CockpitSnapshot = {
  healthLevel: "idle",
  selectedPoolId: null,
  availablePlans: [],
  bottleneck: null,
  activeOverrides: [],
  inFlightRequests: [],
  pausedAgents: [],
  miniAccounts: [],
  activeAlerts: [],
  generatedAtMs: Date.now(),
};

export async function cockpitGetSnapshot(): Promise<CockpitSnapshot> {
  if (!isTauri()) return mockSnapshot;
  return invoke<CockpitSnapshot>("cockpit_get_snapshot");
}

export async function cockpitQuickSwitch(params: {
  poolId: string;
  modelId: string;
  targetAccountId: string;
  previousAccountId: string;
}): Promise<CockpitSnapshot> {
  if (!isTauri()) {
    mockSnapshot = {
      ...mockSnapshot,
      activeOverrides: [
        {
          poolId: params.poolId,
          modelId: params.modelId,
          pinnedAccountId: params.targetAccountId,
          pinnedAccountLabel: params.targetAccountId,
          pinnedToolId: "",
          previousAccountId: params.previousAccountId,
          previousAccountLabel: params.previousAccountId,
          pinnedAtMs: Date.now(),
          previousRecovered: false,
          effective: true,
        },
      ],
      activeAlerts: mockSnapshot.activeAlerts.filter(
        (a) => !(a.poolId === params.poolId && a.modelId === params.modelId)
      ),
      generatedAtMs: Date.now(),
    };
    return mockSnapshot;
  }
  return invoke<CockpitSnapshot>("cockpit_quick_switch", params);
}

export async function cockpitClearOverride(params: {
  poolId: string;
  modelId: string;
}): Promise<CockpitSnapshot> {
  if (!isTauri()) {
    mockSnapshot = {
      ...mockSnapshot,
      activeOverrides: mockSnapshot.activeOverrides.filter(
        (o) => !(o.poolId === params.poolId && o.modelId === params.modelId)
      ),
      activeAlerts: mockSnapshot.activeAlerts.filter(
        (a) =>
          !(
            a.kind === "recovery" &&
            a.poolId === params.poolId &&
            a.modelId === params.modelId
          )
      ),
      generatedAtMs: Date.now(),
    };
    return mockSnapshot;
  }
  return invoke<CockpitSnapshot>("cockpit_clear_override", params);
}

export async function cockpitPauseAgent(agentId: string): Promise<CockpitSnapshot> {
  if (!isTauri()) {
    const next = Array.from(new Set([...mockSnapshot.pausedAgents, agentId])).sort();
    mockSnapshot = { ...mockSnapshot, pausedAgents: next, generatedAtMs: Date.now() };
    return mockSnapshot;
  }
  return invoke<CockpitSnapshot>("cockpit_pause_agent", { agentId });
}

export async function cockpitResumeAgent(agentId: string): Promise<CockpitSnapshot> {
  if (!isTauri()) {
    mockSnapshot = {
      ...mockSnapshot,
      pausedAgents: mockSnapshot.pausedAgents.filter((a) => a !== agentId),
      generatedAtMs: Date.now(),
    };
    return mockSnapshot;
  }
  return invoke<CockpitSnapshot>("cockpit_resume_agent", { agentId });
}

export async function cockpitDismissAlert(alertId: string): Promise<CockpitSnapshot> {
  if (!isTauri()) {
    mockSnapshot = {
      ...mockSnapshot,
      activeAlerts: mockSnapshot.activeAlerts.filter((a) => a.id !== alertId),
      generatedAtMs: Date.now(),
    };
    return mockSnapshot;
  }
  return invoke<CockpitSnapshot>("cockpit_dismiss_alert", { alertId });
}

export async function cockpitSelectPlan(poolId: string | null): Promise<CockpitSnapshot> {
  if (!isTauri()) {
    mockSnapshot = { ...mockSnapshot, selectedPoolId: poolId, generatedAtMs: Date.now() };
    return mockSnapshot;
  }
  return invoke<CockpitSnapshot>("cockpit_select_plan", { poolId });
}
