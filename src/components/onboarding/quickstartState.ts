/**
 * 新用户上手清单与悬浮驾驶舱首次提示的本地持久化状态。
 *
 * 测试环境默认视为「已关闭/已看过」，避免干扰既有 Dashboard / CapsuleWindow 单测；
 * 单元测试如需验证显示分支，可传入 `bypassTestGuard = true` 或组件显式 prop。
 */
export const QUICKSTART_DISMISSED_KEY = "qwitch.quickstart.dismissed.v1";
export const QUICKSTART_COLLAPSED_KEY = "qwitch.quickstart.collapsed.v1";
export const COCKPIT_TIP_DISMISSED_KEY = "qwitch.cockpit.tip.v1";

function isTestMode(): boolean {
  try {
    return typeof import.meta !== "undefined" && import.meta.env?.MODE === "test";
  } catch {
    return false;
  }
}

function readFlag(key: string): boolean {
  if (typeof window === "undefined") return false;
  try {
    return window.localStorage.getItem(key) === "1";
  } catch {
    return false;
  }
}

function writeFlag(key: string, value: boolean): void {
  if (typeof window === "undefined") return;
  try {
    if (value) {
      window.localStorage.setItem(key, "1");
    } else {
      window.localStorage.removeItem(key);
    }
  } catch {
    // ignore storage quota / privacy mode errors
  }
}

export function isQuickstartDismissed(bypassTestGuard = false): boolean {
  if (!bypassTestGuard && isTestMode()) return true;
  return readFlag(QUICKSTART_DISMISSED_KEY);
}

export function setQuickstartDismissed(dismissed: boolean): void {
  writeFlag(QUICKSTART_DISMISSED_KEY, dismissed);
}

export function isQuickstartCollapsed(): boolean {
  return readFlag(QUICKSTART_COLLAPSED_KEY);
}

export function setQuickstartCollapsed(collapsed: boolean): void {
  writeFlag(QUICKSTART_COLLAPSED_KEY, collapsed);
}

export function isCockpitTipDismissed(bypassTestGuard = false): boolean {
  if (!bypassTestGuard && isTestMode()) return true;
  return readFlag(COCKPIT_TIP_DISMISSED_KEY);
}

export function setCockpitTipDismissed(dismissed: boolean): void {
  writeFlag(COCKPIT_TIP_DISMISSED_KEY, dismissed);
}
