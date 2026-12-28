import { invoke } from "@tauri-apps/api/core";
import { createMockCockpitSnapshot } from "../../data/mockCockpitSnapshot";
import type { AppSettings, CockpitSnapshot } from "../../types/qwitch";

export type CapsuleMode = "collapsed" | "docked_left" | "docked_right" | "expanded";

const isTauri = () => typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

let mockSnapshot: CockpitSnapshot | null = import.meta.env.DEV
  ? createMockCockpitSnapshot()
  : null;

function requireMockSnapshot(): CockpitSnapshot {
  if (!mockSnapshot) {
    throw new Error("Mock cockpit snapshot is unavailable in production builds");
  }
  return mockSnapshot;
}

export async function cockpitGetSnapshot(): Promise<CockpitSnapshot> {
  if (!isTauri()) return requireMockSnapshot();
  return invoke<CockpitSnapshot>("cockpit_get_snapshot");
}

export async function cockpitToggleGateway(): Promise<CockpitSnapshot> {
  if (!isTauri()) {
    const current = requireMockSnapshot();
    mockSnapshot = {
      ...current,
      gatewayRunning: !current.gatewayRunning,
      generatedAtMs: Date.now(),
    };
    return mockSnapshot;
  }
  await invoke<boolean>("capsule_toggle_gateway");
  return cockpitGetSnapshot();
}

export async function cockpitQuickSwitch(params: {
  poolId: string;
  modelId: string;
  targetAccountId: string;
  previousAccountId: string;
}): Promise<CockpitSnapshot> {
  if (!isTauri()) {
    const current = requireMockSnapshot();
    mockSnapshot = {
      ...current,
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
      activeAlerts: current.activeAlerts.filter(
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
    const current = requireMockSnapshot();
    mockSnapshot = {
      ...current,
      activeOverrides: current.activeOverrides.filter(
        (o) => !(o.poolId === params.poolId && o.modelId === params.modelId)
      ),
      activeAlerts: current.activeAlerts.filter(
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
    const current = requireMockSnapshot();
    const next = Array.from(new Set([...current.pausedAgents, agentId])).sort();
    mockSnapshot = { ...current, pausedAgents: next, generatedAtMs: Date.now() };
    return mockSnapshot;
  }
  return invoke<CockpitSnapshot>("cockpit_pause_agent", { agentId });
}

export async function cockpitResumeAgent(agentId: string): Promise<CockpitSnapshot> {
  if (!isTauri()) {
    const current = requireMockSnapshot();
    mockSnapshot = {
      ...current,
      pausedAgents: current.pausedAgents.filter((a) => a !== agentId),
      generatedAtMs: Date.now(),
    };
    return mockSnapshot;
  }
  return invoke<CockpitSnapshot>("cockpit_resume_agent", { agentId });
}

export async function cockpitDismissAlert(alertId: string): Promise<CockpitSnapshot> {
  if (!isTauri()) {
    const current = requireMockSnapshot();
    mockSnapshot = {
      ...current,
      activeAlerts: current.activeAlerts.filter((a) => a.id !== alertId),
      generatedAtMs: Date.now(),
    };
    return mockSnapshot;
  }
  return invoke<CockpitSnapshot>("cockpit_dismiss_alert", { alertId });
}

export async function cockpitSelectPlan(
  poolId: string | null,
  agentId?: string | null
): Promise<CockpitSnapshot> {
  if (!isTauri()) {
    const current = requireMockSnapshot();
    mockSnapshot = {
      ...current,
      selectedPoolId: poolId,
      selectedAgentId: agentId ?? null,
      generatedAtMs: Date.now(),
    };
    return mockSnapshot;
  }
  return invoke<CockpitSnapshot>("cockpit_select_plan", {
    poolId,
    agentId: agentId ?? null,
  });
}

export async function capsuleSetMode(
  mode: CapsuleMode,
  expandedHeight?: number
): Promise<CapsuleMode> {
  if (!isTauri()) return mode;
  return invoke<CapsuleMode>("capsule_set_mode", {
    mode,
    expandedHeight: expandedHeight ?? null,
  });
}

export async function capsuleSetExcludeCapture(exclude: boolean): Promise<AppSettings | null> {
  if (!isTauri()) return null;
  return invoke<AppSettings>("capsule_set_exclude_capture", { exclude });
}

export async function capsuleSetPinned(pinned: boolean): Promise<AppSettings | null> {
  if (!isTauri()) return null;
  return invoke<AppSettings>("capsule_set_pinned", { pinned });
}

export async function capsuleOpenMainTarget(target?: {
  nav?: string;
  agentId?: string;
}): Promise<void> {
  if (!isTauri()) return;
  return invoke<void>("capsule_open_main_target", {
    nav: target?.nav ?? null,
    agentId: target?.agentId ?? null,
  });
}
