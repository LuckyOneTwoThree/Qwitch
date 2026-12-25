import { useCallback, useEffect, useRef, useState } from "react";
import type { ToastState, ToastTone } from "../types/qwitch";

/** 悬停期间已到期时，移开鼠标后保留的最短可读宽限（避免提示被瞬间吞掉）。 */
const TOAST_RESUME_GRACE_MS = 1000;

/** Toast 状态与自动消失计时器（支持悬停暂停/恢复）；卸载时清理定时器。 */
export function useToast() {
  const [toast, setToast] = useState<ToastState | null>(null);
  const toastTimerRef = useRef<number | null>(null);
  const toastSeqRef = useRef(0);
  const remainingMsRef = useRef(0);
  const startedAtRef = useRef(0);
  const activeIdRef = useRef(0);

  const clearTimer = useCallback(() => {
    if (toastTimerRef.current !== null) {
      window.clearTimeout(toastTimerRef.current);
      toastTimerRef.current = null;
    }
  }, []);

  useEffect(() => clearTimer, [clearTimer]);

  const startTimer = useCallback(
    (id: number, ms: number) => {
      clearTimer();
      if (ms <= 0) {
        setToast((prev) => (prev && prev.id === id ? null : prev));
        if (activeIdRef.current === id) activeIdRef.current = 0;
        return;
      }
      startedAtRef.current = Date.now();
      remainingMsRef.current = ms;
      toastTimerRef.current = window.setTimeout(() => {
        setToast((prev) => (prev && prev.id === id ? null : prev));
        toastTimerRef.current = null;
        remainingMsRef.current = 0;
        if (activeIdRef.current === id) activeIdRef.current = 0;
      }, ms);
    },
    [clearTimer]
  );

  const dismissToast = useCallback(() => {
    clearTimer();
    remainingMsRef.current = 0;
    activeIdRef.current = 0;
    setToast(null);
  }, [clearTimer]);

  const pauseToast = useCallback(() => {
    if (toastTimerRef.current === null) return;
    clearTimer();
    const elapsed = Date.now() - startedAtRef.current;
    remainingMsRef.current = Math.max(0, remainingMsRef.current - elapsed);
  }, [clearTimer]);

  const resumeToast = useCallback(() => {
    if (toastTimerRef.current !== null) return;
    const id = activeIdRef.current;
    if (id <= 0) return;
    const remaining = remainingMsRef.current;
    // 悬停期间已到期（remaining 被 clamp 到 0）时不能立刻清空：
    // 用户刚移开鼠标，提示会像被吞掉一样消失；给一段最短可读宽限再收起。
    startTimer(id, remaining > 0 ? remaining : TOAST_RESUME_GRACE_MS);
  }, [startTimer]);

  const showToast = useCallback(
    (message: string, tone: ToastTone = "info") => {
      clearTimer();
      const id = ++toastSeqRef.current;
      activeIdRef.current = id;
      const durationMs = tone === "error" ? 6500 : tone === "warning" ? 4500 : 3400;
      setToast({ id, message, tone, durationMs });
      startTimer(id, durationMs);
    },
    [clearTimer, startTimer]
  );

  return { toast, showToast, dismissToast, pauseToast, resumeToast };
}
