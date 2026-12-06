import type { ClientHostStatus } from "../types/qwitch";

/**
 * 客户端运行状态的**三态**视图。
 *
 * 后端 `running_state` 区分 `running` / `stopped` / `unknown`：
 * `ps` 与 `pgrep` 都读不到时（沙箱、系统隐私设置拦截、探测超时）无法下结论。
 * 过去这里只有 `is_running: bool`，探测失败被一律当成「在运行」，
 * 表现就是客户端明明退出了、界面却永远显示「桌面端运行中」。
 */
export type ClientRunningState = "running" | "stopped" | "unknown";

/**
 * 取三态结果。
 *
 * 兼容旧后端（没有 `runningState` 字段）：退回 `isRunning` 的两态判断，
 * 保证前端先于后端上线时不会报错。
 */
export function resolveRunningState(
  status?: ClientHostStatus | null
): ClientRunningState {
  if (!status) return "stopped";
  const raw = status.runningState;
  if (raw === "running" || raw === "stopped" || raw === "unknown") return raw;
  return status.isRunning ? "running" : "stopped";
}

/** 仅当**确认**在运行时为 true（`unknown` 不算）。 */
export function isRunningConfirmed(status?: ClientHostStatus | null): boolean {
  return resolveRunningState(status) === "running";
}

/** 探测手段不可用，结论未知。 */
export function isRunningUnknown(status?: ClientHostStatus | null): boolean {
  return resolveRunningState(status) === "unknown";
}
