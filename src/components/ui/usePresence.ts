import { useEffect, useState } from "react";

/**
 * 轻量进出场生命周期 Hook：
 * - 初始 `open === false` 时直接保持 `mounted === false`，避免首屏闪烁并兼容无动画测试。
 * - `open` 从 `true` 变为 `false` 时保留 DOM `exitMs` 毫秒以播完退场动画，随后卸载。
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
    const timer = window.setTimeout(() => {
      setMounted(false);
    }, exitMs);
    return () => window.clearTimeout(timer);
  }, [open, exitMs]);

  return {
    mounted: open || mounted,
    state: open ? "open" : "closed",
  };
}
