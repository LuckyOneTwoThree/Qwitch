import { describe, expect, it } from "vitest";
import type { ClientHostStatus } from "../types/qwitch";
import { isRunningConfirmed, isRunningUnknown, resolveRunningState } from "./clientStatus";

const base: ClientHostStatus = { toolId: "qoder_cn", isRunning: false };

describe("resolveRunningState", () => {
  it("优先使用后端三态字段", () => {
    expect(resolveRunningState({ ...base, isRunning: true, runningState: "unknown" })).toBe(
      "unknown"
    );
    expect(resolveRunningState({ ...base, isRunning: false, runningState: "running" })).toBe(
      "running"
    );
    expect(resolveRunningState({ ...base, isRunning: true, runningState: "stopped" })).toBe(
      "stopped"
    );
  });

  it("兼容旧后端：没有 runningState 时退回 isRunning 两态", () => {
    expect(resolveRunningState({ ...base, isRunning: true })).toBe("running");
    expect(resolveRunningState({ ...base, isRunning: false })).toBe("stopped");
    // 完全没有状态（尚未探测）按未运行处理
    expect(resolveRunningState(undefined)).toBe("stopped");
    expect(resolveRunningState(null)).toBe("stopped");
  });

  it("探测未知不能被当成「确认在运行」", () => {
    const unknown = { ...base, isRunning: true, runningState: "unknown" as const };
    expect(isRunningConfirmed(unknown)).toBe(false);
    expect(isRunningUnknown(unknown)).toBe(true);
  });
});
