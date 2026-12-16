import type { PluginItemDto } from "../../types/plugin";

/**
 * 完成标记的存储键。
 *
 * 键名保留历史 `.v1` 后缀以兼容存量用户，值存的是「已完成到的引导版本号」。
 * 升级引导版本时只递增 ONBOARDING_VERSION，不要换键，否则老用户记录会被当成按未完成处理。
 */
export const ONBOARDING_STORAGE_KEY = "qwitch.onboarding.completed.v1";
export const ONBOARDING_VERSION = 1;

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

function readStoredOnboardingVersion(): number | null {
  if (typeof window === "undefined") {
    return null;
  }
  try {
    const raw = window.localStorage.getItem(ONBOARDING_STORAGE_KEY);
    if (!raw) return null;
    const parsed = Number.parseInt(raw, 10);
    return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
  } catch {
    return null;
  }
}

export function getOnboardingCompletedVersion(bypassTestGuard = false): number | null {
  if (!bypassTestGuard && isTestMode()) {
    return ONBOARDING_VERSION;
  }
  return readStoredOnboardingVersion();
}

export function isOnboardingCompleted(bypassTestGuard = false): boolean {
  const completedVersion = getOnboardingCompletedVersion(bypassTestGuard);
  return completedVersion !== null && completedVersion >= ONBOARDING_VERSION;
}

export function markOnboardingCompleted(version = ONBOARDING_VERSION): void {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem(ONBOARDING_STORAGE_KEY, String(version));
  } catch {
    // ignore storage quota / privacy mode errors
  }
}

/**
 * 存量老用户（引导功能引入前就已有数据）的补标策略：
 * 只在基线版本（v1）且从未有过任何完成记录时静默补写。未来升级引导版本时不静默打标，
 * 避免老用户被自动跳过新引导。
 */
export function shouldBackfillLegacyOnboarding(): boolean {
  return ONBOARDING_VERSION === 1 && readStoredOnboardingVersion() === null;
}

export function shouldAutoOpenOnboarding(args: {
  hasAccounts: boolean;
  hasBoundAgents: boolean;
  isTestEnv?: boolean;
}): boolean {
  const inTest = args.isTestEnv ?? isTestMode();
  if (inTest) return false;
  if (isOnboardingCompleted(true)) return false;
  const previousVersion = readStoredOnboardingVersion();
  if (previousVersion === null) {
    // 从未完成过任何版本：只有空工作区的新用户才自动进入引导
    return !args.hasAccounts && !args.hasBoundAgents;
  }
  // 完成过旧版本引导：新版本引导对存量用户也展示一次
  return true;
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
