// @vitest-environment jsdom
import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { useFeedbackStore } from "./useFeedbackStore";
import type { BatchProgressState } from "../types/qwitch";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("useFeedbackStore 批量进度自动收起", () => {
  it("结构化 summary 判定失败时按失败停留时长收起（优先于 summaryText/outcome）", () => {
    vi.useFakeTimers();
    const { result } = renderHook(() => useFeedbackStore({ isTauriRuntime: false }));
    const failedProgress: BatchProgressState = {
      action: "claim",
      running: false,
      total: 2,
      completed: 2,
      phase: "done",
      summaryText: "批量任务已完成",
      summary: { kind: "claim_done", succeeded: 1, skipped: 0, failed: 1 },
    };

    act(() => {
      result.current.setBatchProgress(failedProgress);
    });
    act(() => {
      vi.advanceTimersByTime(3200);
    });
    // 失败批次应停留 5000ms，3200ms 时不能收起
    expect(result.current.batchProgress).not.toBeNull();
    act(() => {
      vi.advanceTimersByTime(1800);
    });
    expect(result.current.batchProgress).toBeNull();
  });
});
