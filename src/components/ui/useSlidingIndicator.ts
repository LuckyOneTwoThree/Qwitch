import { useCallback, useLayoutEffect, useRef, useState, type RefObject } from "react";

export interface SlidingIndicatorStyle {
  left: number;
  width: number;
  ready: boolean;
}

/**
 * 测量容器内当前激活 Tab/分段按钮的偏移与宽度，用于渲染平滑滑动的高亮指示器。
 * 支持容器条件挂载/重挂载、语言切换或徽标宽度变化，并在卸载时断开 ResizeObserver。
 */
export function useSlidingIndicator(
  containerRef: RefObject<HTMLElement | null>,
  activeKey: string,
  depKey?: string | number | boolean
): SlidingIndicatorStyle {
  const [indicator, setIndicator] = useState<SlidingIndicatorStyle>({
    left: 0,
    width: 0,
    ready: false,
  });
  const observerRef = useRef<ResizeObserver | null>(null);
  const observedContainerRef = useRef<HTMLElement | null>(null);
  const observedActiveRef = useRef<HTMLElement | null>(null);

  const measure = useCallback(() => {
    const container = containerRef.current;
    if (!container) {
      setIndicator((prev) => (prev.ready ? { ...prev, ready: false } : prev));
      return;
    }

    const escaped =
      typeof CSS !== "undefined" && typeof CSS.escape === "function"
        ? CSS.escape(activeKey)
        : activeKey.replace(/"/g, '\\"');

    const activeEl =
      container.querySelector<HTMLElement>(`[data-tab-key="${escaped}"]`) ??
      container.querySelector<HTMLElement>('[aria-selected="true"]') ??
      container.querySelector<HTMLElement>('[aria-pressed="true"]');

    const observer = observerRef.current;
    if (observer && observedActiveRef.current !== activeEl) {
      if (observedActiveRef.current) {
        observer.unobserve(observedActiveRef.current);
      }
      if (activeEl) {
        observer.observe(activeEl);
      }
      observedActiveRef.current = activeEl;
    }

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

  const measureRef = useRef(measure);
  measureRef.current = measure;
  const rafRef = useRef<number | null>(null);

  // 仅在容器 DOM 刚从 null 挂载或被替换为新节点时重绑观察器并测量；
  // 容器未变时直接返回，避免每次无关重渲染都触发同步回流。
  useLayoutEffect(() => {
    const container = containerRef.current;
    if (observedContainerRef.current === container) {
      return;
    }
    if (observerRef.current) {
      observerRef.current.disconnect();
      observerRef.current = null;
    }
    observedActiveRef.current = null;
    observedContainerRef.current = container;
    if (container && typeof ResizeObserver !== "undefined") {
      const ro = new ResizeObserver(() => {
        if (rafRef.current !== null && typeof cancelAnimationFrame === "function") {
          cancelAnimationFrame(rafRef.current);
        }
        if (typeof requestAnimationFrame === "function") {
          rafRef.current = requestAnimationFrame(() => {
            rafRef.current = null;
            measureRef.current();
          });
        } else {
          measureRef.current();
        }
      });
      ro.observe(container);
      // 除容器与激活项外，一并观察直接子节点：容器宽度固定时，兄弟节点变宽会让激活项的
      // offsetLeft 变化而容器与激活项自身的尺寸都不变，此时只有观察兄弟节点才能触发重测。
      for (const child of Array.from(container.children)) {
        ro.observe(child);
      }
      observerRef.current = ro;
    }
    measureRef.current();
  });

  useLayoutEffect(() => {
    measure();
  }, [measure, depKey]);

  useLayoutEffect(() => {
    if (typeof ResizeObserver !== "undefined") {
      return () => {
        if (rafRef.current !== null && typeof cancelAnimationFrame === "function") {
          cancelAnimationFrame(rafRef.current);
          rafRef.current = null;
        }
        observerRef.current?.disconnect();
        observerRef.current = null;
        observedContainerRef.current = null;
        observedActiveRef.current = null;
      };
    }
    const onResize = () => measureRef.current();
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  return indicator;
}
