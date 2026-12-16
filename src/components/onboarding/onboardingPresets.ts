import type { PluginItemDto } from "../../types/plugin";

export const ONBOARDING_STORAGE_KEY = "qwitch.onboarding.completed.v1";

export const INTERNATIONAL_EGRESS_IDS: readonly string[] = [
  "codex_sub",
  "github_copilot",
  "claude_sub",
  "workbuddy_ai",
];

export const CHINA_EGRESS_IDS: readonly string[] = [
  "trae_cn",
  "workbuddy",
  "qoder_cn",
  "minimax_code_cn",
  "lobsterai",
  "doubaowork",
  "codearts",
];

export const INTERNATIONAL_INGRESS_IDS: readonly string[] = [
  "claude_code",
  "codex_desktop",
  "opencode",
  "claude_desktop",
  "hermes",
];

export const CHINA_INGRESS_IDS: readonly string[] = [
  "dsh",
  "mimo",
  "minimax_code",
  "zcode",
];

export type OnboardingPresetId = "global" | "china" | "detected" | "all";

function isTestMode(): boolean {
  try {
    return typeof import.meta !== "undefined" && import.meta.env?.MODE === "test";
  } catch {
    return false;
  }
}

export function isOnboardingCompleted(bypassTestGuard = false): boolean {
  if (!bypassTestGuard && isTestMode()) {
    return true;
  }
  if (typeof window === "undefined") {
    return false;
  }
  try {
    return window.localStorage.getItem(ONBOARDING_STORAGE_KEY) === "1";
  } catch {
    return false;
  }
}

export function markOnboardingCompleted(): void {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem(ONBOARDING_STORAGE_KEY, "1");
  } catch {
    // ignore storage quota / privacy mode errors
  }
}

export function shouldAutoOpenOnboarding(args: {
  hasAccounts: boolean;
  hasBoundAgents: boolean;
  isTestEnv?: boolean;
}): boolean {
  const inTest = args.isTestEnv ?? isTestMode();
  if (inTest) return false;
  if (isOnboardingCompleted(true)) return false;
  return !args.hasAccounts && !args.hasBoundAgents;
}

export function isInternationalEgress(id: string): boolean {
  return INTERNATIONAL_EGRESS_IDS.includes(id);
}

export function isChinaEgress(id: string): boolean {
  return CHINA_EGRESS_IDS.includes(id);
}

export function computePresetSelection(
  preset: OnboardingPresetId,
  egressPlugins: ReadonlyArray<PluginItemDto>,
  ingressPlugins: ReadonlyArray<PluginItemDto>,
  detectedAgentIds: ReadonlySet<string>
): { egress: Set<string>; ingress: Set<string> } {
  const egressIds = new Set(egressPlugins.map((p) => p.id));
  const ingressIds = new Set(ingressPlugins.map((p) => p.id));

  const pickValid = (ids: ReadonlyArray<string>, pool: ReadonlySet<string>) =>
    new Set(ids.filter((id) => pool.has(id)));

  switch (preset) {
    case "global": {
      const egress = pickValid(INTERNATIONAL_EGRESS_IDS, egressIds);
      const ingress = pickValid(INTERNATIONAL_INGRESS_IDS, ingressIds);
      for (const id of detectedAgentIds) {
        if (ingressIds.has(id)) ingress.add(id);
      }
      return { egress, ingress };
    }
    case "china": {
      const egress = pickValid(CHINA_EGRESS_IDS, egressIds);
      const ingress = pickValid(
        ["claude_code", "codex_desktop", "opencode", ...CHINA_INGRESS_IDS],
        ingressIds
      );
      for (const id of detectedAgentIds) {
        if (ingressIds.has(id)) ingress.add(id);
      }
      return { egress, ingress };
    }
    case "detected": {
      const ingress = new Set<string>();
      for (const id of detectedAgentIds) {
        if (ingressIds.has(id)) ingress.add(id);
      }
      if (ingress.size === 0) {
        for (const id of ["claude_code", "codex_desktop", "opencode"]) {
          if (ingressIds.has(id)) ingress.add(id);
        }
      }
      const egress = new Set<string>();
      if (ingress.has("codex_desktop") || ingress.has("opencode")) {
        if (egressIds.has("codex_sub")) egress.add("codex_sub");
      }
      if (ingress.has("claude_code") || ingress.has("claude_desktop")) {
        if (egressIds.has("claude_sub")) egress.add("claude_sub");
      }
      if (egressIds.has("github_copilot")) egress.add("github_copilot");
      if (egress.size === 0) {
        for (const id of INTERNATIONAL_EGRESS_IDS) {
          if (egressIds.has(id)) egress.add(id);
        }
      }
      return { egress, ingress };
    }
    case "all":
    default:
      return { egress: egressIds, ingress: ingressIds };
  }
}
