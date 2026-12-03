import { useEffect, useState } from "react";

function prefersReducedMotion(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  );
}

/**
 * 轻量进出场生命周期 Hook：
 * - 初始 `open === false` 时直接保持 `mounted === false`，不创建多余定时器。
 * - `open` 从 `true` 变为 `false` 时保留 DOM `exitMs` 毫秒以播完退场动画（减弱动态效果偏好时立即卸载）。
 */
export function usePresence(
  open: boolean,
  exitMs = 150
): { mounted: boolean; state: "open" | "closed" } {
  const [mounted, setMounted] = useState(open);

  useEffect(() => {
    if (open) {
      setMounted(true);
      return;
    }
    if (!mounted) return;
    if (exitMs <= 0 || prefersReducedMotion()) {
      setMounted(false);
      return;
    }
    const timer = window.setTimeout(() => {
      setMounted(false);
    }, exitMs);
    return () => window.clearTimeout(timer);
  }, [open, mounted, exitMs]);

  return {
    mounted: open || mounted,
    state: open ? "open" : "closed",
  };
}
