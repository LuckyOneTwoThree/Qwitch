// @vitest-environment jsdom
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useToast } from "./useToast";

describe("useToast", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("shows a toast and auto-dismisses after the tone duration", () => {
    const { result } = renderHook(() => useToast());
    act(() => result.current.showToast("hello", "info"));
    expect(result.current.toast?.message).toBe("hello");
    act(() => vi.advanceTimersByTime(3399));
    expect(result.current.toast).not.toBeNull();
    act(() => vi.advanceTimersByTime(1));
    expect(result.current.toast).toBeNull();
  });

  it("keeps error toasts longer than info toasts", () => {
    const { result } = renderHook(() => useToast());
    act(() => result.current.showToast("boom", "error"));
    act(() => vi.advanceTimersByTime(6499));
    expect(result.current.toast?.tone).toBe("error");
    act(() => vi.advanceTimersByTime(1));
    expect(result.current.toast).toBeNull();
  });

  it("a newer toast is not dismissed by the older timer", () => {
    const { result } = renderHook(() => useToast());
    act(() => result.current.showToast("first", "info"));
    act(() => vi.advanceTimersByTime(2000));
    act(() => result.current.showToast("second", "info"));
    act(() => vi.advanceTimersByTime(2000));
    expect(result.current.toast?.message).toBe("second");
  });

  it("dismissToast clears immediately", () => {
    const { result } = renderHook(() => useToast());
    act(() => result.current.showToast("x", "warning"));
    act(() => result.current.dismissToast());
    expect(result.current.toast).toBeNull();
  });

  it("pauseToast freezes remaining time and resumeToast continues from it", () => {
    const { result } = renderHook(() => useToast());
    act(() => result.current.showToast("hover", "info"));
    act(() => vi.advanceTimersByTime(1900));
    act(() => result.current.pauseToast());
    // 悬停时间远超原剩余时长，暂停期间不得被计时器清掉
    act(() => vi.advanceTimersByTime(10_000));
    expect(result.current.toast?.message).toBe("hover");
    act(() => result.current.resumeToast());
    act(() => vi.advanceTimersByTime(1499));
    expect(result.current.toast?.message).toBe("hover");
    act(() => vi.advanceTimersByTime(1));
    expect(result.current.toast).toBeNull();
  });

  it("resumeToast keeps the toast for a grace period when pauseToast clamped remainingMs to 0", () => {
    const { result } = renderHook(() => useToast());
    act(() => result.current.showToast("edge", "info"));
    // 模拟事件循环延迟：悬停发生在名义到期之后，remainingMs 被 clamp 到 0
    vi.setSystemTime(Date.now() + 4000);
    act(() => result.current.pauseToast());
    expect(result.current.toast?.message).toBe("edge");
    act(() => result.current.resumeToast());
    expect(result.current.toast?.message).toBe("edge");
    act(() => vi.advanceTimersByTime(999));
    expect(result.current.toast?.message).toBe("edge");
    act(() => vi.advanceTimersByTime(1));
    expect(result.current.toast).toBeNull();
  });

  it("resumeToast is a no-op while the timer is already running", () => {
    const { result } = renderHook(() => useToast());
    act(() => result.current.showToast("running", "info"));
    act(() => vi.advanceTimersByTime(1000));
    act(() => result.current.resumeToast());
    act(() => vi.advanceTimersByTime(2399));
    expect(result.current.toast?.message).toBe("running");
    act(() => vi.advanceTimersByTime(1));
    expect(result.current.toast).toBeNull();
  });

  it("does not resurrect a dismissed toast on resumeToast", () => {
    const { result } = renderHook(() => useToast());
    act(() => result.current.showToast("gone", "info"));
    act(() => result.current.dismissToast());
    act(() => result.current.resumeToast());
    expect(result.current.toast).toBeNull();
    act(() => vi.advanceTimersByTime(2000));
    expect(result.current.toast).toBeNull();
  });
});
