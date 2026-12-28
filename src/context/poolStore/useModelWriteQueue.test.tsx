// @vitest-environment jsdom
import { act, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { useModelWriteQueue } from "./useModelWriteQueue";
import type { PendingModelWrite } from "../usePoolPrototypeStore.modelPlan";

function makeWrite(overrides: Partial<PendingModelWrite> = {}): PendingModelWrite {
  return {
    kind: "plan",
    poolId: "pool-1",
    toolId: "workbuddy",
    modelIds: ["deepseek-v4-pro"],
    defaultModelKey: null,
    message: "已开放模型",
    ...overrides,
  };
}

describe("useModelWriteQueue 失败重试", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("写命令失败时保留 pending 并自动重试，成功后清除并提示", async () => {
    vi.useFakeTimers();
    const pending = new Map<string, PendingModelWrite>();
    const write = makeWrite();
    pending.set("plan:pool-1:workbuddy", write);
    const syncWorkspaceCommand = vi
      .fn()
      .mockResolvedValueOnce(false)
      .mockResolvedValueOnce(true);
    const notify = vi.fn();
    const pendingRef = { current: pending };

    const refreshWorkspace = vi.fn().mockResolvedValue(true);
    const { result } = renderHook(() =>
      useModelWriteQueue({
        syncWorkspaceCommand,
        notify,
        pendingModelWritesRef: pendingRef,
        refreshWorkspace,
      })
    );

    await act(async () => {
      await result.current.flushModelWrites();
    });

    expect(syncWorkspaceCommand).toHaveBeenCalledTimes(1);
    expect(pending.get("plan:pool-1:workbuddy")).toBe(write);
    expect(notify).not.toHaveBeenCalledWith(write.message, "success");

    await act(async () => {
      await vi.advanceTimersByTimeAsync(1000);
    });

    expect(syncWorkspaceCommand).toHaveBeenCalledTimes(2);
    expect(pending.has("plan:pool-1:workbuddy")).toBe(false);
    expect(notify).toHaveBeenCalledWith(write.message, "success");
  });

  it("失败后同一 key 被新勾选覆盖时，旧写入不会覆盖新写入", async () => {
    vi.useFakeTimers();
    const pending = new Map<string, PendingModelWrite>();
    const oldWrite = makeWrite({ modelIds: ["deepseek-v4-pro"] });
    const newWrite = makeWrite({ modelIds: ["deepseek-v4-pro", "glm-5.3"] });
    pending.set("plan:pool-1:workbuddy", oldWrite);
    let resolveFirst!: (ok: boolean) => void;
    const syncWorkspaceCommand = vi
      .fn()
      .mockImplementationOnce(
        () =>
          new Promise<boolean>((resolve) => {
            resolveFirst = resolve;
          })
      )
      .mockResolvedValueOnce(true);
    const notify = vi.fn();
    const pendingRef = { current: pending };

    const refreshWorkspace = vi.fn().mockResolvedValue(true);
    const { result } = renderHook(() =>
      useModelWriteQueue({
        syncWorkspaceCommand,
        notify,
        pendingModelWritesRef: pendingRef,
        refreshWorkspace,
      })
    );

    let flushPromise!: Promise<void>;
    act(() => {
      flushPromise = result.current.flushModelWrites();
    });
    await act(async () => {
      await Promise.resolve();
    });
    result.current.queueModelWrite(newWrite);
    resolveFirst(false);
    await act(async () => {
      await flushPromise;
    });

    expect(pending.get("plan:pool-1:workbuddy")).toBe(newWrite);
    expect(notify).not.toHaveBeenCalledWith(oldWrite.message, "success");

    await act(async () => {
      await vi.advanceTimersByTimeAsync(250);
    });

    expect(syncWorkspaceCommand).toHaveBeenCalledTimes(2);
    expect(syncWorkspaceCommand.mock.calls[1]?.[1]).toMatchObject({
      modelIds: ["deepseek-v4-pro", "glm-5.3"],
    });
    expect(pending.has("plan:pool-1:workbuddy")).toBe(false);
    expect(notify).toHaveBeenCalledWith(newWrite.message, "success");
  });

  it("重试超限后清理 pending、回读快照并提示错误", async () => {
    vi.useFakeTimers();
    const pending = new Map<string, PendingModelWrite>();
    const write = makeWrite();
    pending.set("plan:pool-1:workbuddy", write);
    const syncWorkspaceCommand = vi.fn().mockResolvedValue(false);
    const notify = vi.fn();
    const refreshWorkspace = vi.fn().mockResolvedValue(true);
    const pendingRef = { current: pending };

    const { result } = renderHook(() =>
      useModelWriteQueue({
        syncWorkspaceCommand,
        notify,
        pendingModelWritesRef: pendingRef,
        refreshWorkspace,
      })
    );

    await act(async () => {
      await result.current.flushModelWrites();
    });
    for (let i = 0; i < 3; i += 1) {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(1000);
      });
    }

    expect(syncWorkspaceCommand).toHaveBeenCalledTimes(4);
    expect(pending.has("plan:pool-1:workbuddy")).toBe(false);
    expect(refreshWorkspace).toHaveBeenCalledTimes(1);
    expect(notify).toHaveBeenCalledWith(expect.stringContaining("同步失败"), "error");
  });
});
