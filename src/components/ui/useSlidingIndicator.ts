import { useCallback, useLayoutEffect, useState, type RefObject } from "react";

export interface SlidingIndicatorStyle {
  left: number;
  width: number;
  ready: boolean;
}

/**
 * 测量容器内当前激活 Tab/分段按钮的偏移与宽度，用于渲染平滑滑动的高亮指示器。
 */
export function useSlidingIndicator(
  containerRef: RefObject<HTMLElement | null>,
  activeKey: string
): SlidingIndicatorStyle {
  const [indicator, setIndicator] = useState<SlidingIndicatorStyle>({
    left: 0,
    width: 0,
    ready: false,
  });

  const measure = useCallback(() => {
    const container = containerRef.current;
    if (!container) return;

    const escaped =
      typeof CSS !== "undefined" && typeof CSS.escape === "function"
        ? CSS.escape(activeKey)
        : activeKey.replace(/"/g, '\\"');

    const activeEl =
      container.querySelector<HTMLElement>(`[data-tab-key="${escaped}"]`) ??
      container.querySelector<HTMLElement>('[aria-selected="true"]') ??
      container.querySelector<HTMLElement>('[aria-pressed="true"]');

    if (!activeEl) {
      setIndicator((prev) => (prev.ready ? { ...prev, ready: false } : prev));
      return;
    }

    const left = activeEl.offsetLeft;
    const width = activeEl.offsetWidth;
    if (width <= 0) {
      setIndicator((prev) => (prev.ready ? { ...prev, ready: false } : prev));
      return;
    }

    setIndicator((prev) =>
      prev.left === left && prev.width === width && prev.ready
        ? prev
        : { left, width, ready: true }
    );
  }, [containerRef, activeKey]);

  useLayoutEffect(() => {
    measure();
    const container = containerRef.current;
    if (!container) return;

    if (typeof ResizeObserver !== "undefined") {
      const observer = new ResizeObserver(() => {
        measure();
      });
      observer.observe(container);
      return () => observer.disconnect();
    }

    window.addEventListener("resize", measure);
    return () => window.removeEventListener("resize", measure);
  }, [containerRef, measure]);

  return indicator;
}
