import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { RefObject } from "react";

const DEFAULT_VIEWPORT_HEIGHT = 800;

export interface VirtualListOptions {
  /** 行键（稳定标识，用于缓存测量高度）；数组引用应保持稳定。 */
  keys: string[];
  /** 未测量行的估算高度（px）；固定行高时直接传数字。 */
  estimateHeight: number | ((index: number) => number);
  /** 视口上下额外渲染的行数。 */
  overscan?: number;
  /** 行数不超过该阈值时全量渲染，避免小列表承担虚拟化开销。 */
  threshold?: number;
  /** 行高固定时跳过 ResizeObserver 测量。 */
  fixedHeight?: boolean;
}

export interface VirtualListResult {
  listRef: RefObject<HTMLDivElement>;
  virtualized: boolean;
  start: number;
  end: number;
  /** 视口内首个可见行索引（不含 overscan），用于吸顶表头与向上滚动补偿。 */
  firstVisible: number;
  topSpacer: number;
  bottomSpacer: number;
  /** 行偏移前缀和（长度 count + 1），供调用方按任意行集合自行排布占位。 */
  offsets: number[];
  /** 取得某行的 ref 回调（按 key 缓存，避免每次渲染重新 observe）。 */
  getRowRef: (key: string) => (el: HTMLElement | null) => void;
  scrollToIndex: (index: number, align?: "start" | "center" | "nearest") => void;
  /** 外部测量导致视口上方高度变化时，补偿滚动偏移。 */
  adjustScroll: (delta: number) => void;
}

interface LayoutState {
  scrollTop: number;
  viewportHeight: number;
  listTop: number;
}

function findScrollParent(el: HTMLElement | null): HTMLElement | null {
  if (typeof window === "undefined") return null;
  let node = el?.parentElement ?? null;
  while (node) {
    const overflowY = window.getComputedStyle(node).overflowY;
    if (overflowY === "auto" || overflowY === "scroll" || overflowY === "overlay") return node;
    node = node.parentElement;
  }
  return null;
}

function scheduleFrame(fn: () => void): () => void {
  if (typeof requestAnimationFrame === "function") {
    const id = requestAnimationFrame(fn);
    return () => cancelAnimationFrame(id);
  }
  const id = setTimeout(fn, 0);
  return () => clearTimeout(id);
}

function readWindowScroll(): number {
  if (typeof window === "undefined") return 0;
  return window.scrollY || document.documentElement?.scrollTop || 0;
}

function writeWindowScroll(top: number) {
  if (typeof document === "undefined") return;
  document.documentElement.scrollTop = top;
  if (document.body) document.body.scrollTop = top;
}

/**
 * 轻量虚拟列表：按滚动容器视口只渲染可见行 + overscan，上下用占位撑起总高度。
 *
 * 不依赖第三方库；行高可变时通过 ResizeObserver 实测并缓存（按 key），
 * 未测量行先用估算高度。列表位于主滚动容器（<main>）内时自动找到它。
 */
export function useVirtualList({
  keys,
  estimateHeight,
  overscan = 4,
  threshold = 40,
  fixedHeight = false,
}: VirtualListOptions): VirtualListResult {
  const count = keys.length;
  const virtualized = count > threshold;
  const keyToIndex = useMemo(() => {
    const map = new Map<string, number>();
    for (let i = 0; i < keys.length; i += 1) map.set(keys[i], i);
    return map;
  }, [keys]);
  const listRef = useRef<HTMLDivElement>(null);
  const [layout, setLayout] = useState<LayoutState>({
    scrollTop: 0,
    viewportHeight: 0,
    listTop: 0,
  });
  const [heightVersion, setHeightVersion] = useState(0);

  const heightsRef = useRef(new Map<string, number>());
  const elementsRef = useRef(new Map<string, HTMLElement>());
  const keyByElementRef = useRef(new WeakMap<Element, string>());
  const observerRef = useRef<ResizeObserver | null>(null);
  const bumpScheduledRef = useRef(false);
  const bumpCancelRef = useRef<(() => void) | null>(null);
  const rowRefCallbacksRef = useRef(new Map<string, (el: HTMLElement | null) => void>());
  const keyToIndexRef = useRef(keyToIndex);
  keyToIndexRef.current = keyToIndex;
  const virtualizedRef = useRef(virtualized);
  virtualizedRef.current = virtualized;

  const keysRef = useRef(keys);
  keysRef.current = keys;
  const estimateRef = useRef(estimateHeight);
  estimateRef.current = estimateHeight;
  const layoutRef = useRef(layout);
  layoutRef.current = layout;
  const rangeRef = useRef({ start: 0, end: count, firstVisible: 0 });
  const offsetsRef = useRef<number[]>([0]);

  useEffect(() => {
    const present = keyToIndexRef.current;
    const elements = elementsRef.current;
    for (const [key, el] of elements) {
      if (present.has(key)) continue;
      observerRef.current?.unobserve(el);
      keyByElementRef.current.delete(el);
      elements.delete(key);
    }
    for (const key of heightsRef.current.keys()) {
      if (!present.has(key)) heightsRef.current.delete(key);
    }
    for (const key of rowRefCallbacksRef.current.keys()) {
      if (!present.has(key)) rowRefCallbacksRef.current.delete(key);
    }
  }, [keys]);

  const applyLayout = useCallback((next: LayoutState) => {
    setLayout((prev) =>
      prev.scrollTop === next.scrollTop &&
      prev.viewportHeight === next.viewportHeight &&
      prev.listTop === next.listTop
        ? prev
        : next
    );
  }, []);

  const estimateFor = useCallback((index: number) => {
    const est = estimateRef.current;
    return typeof est === "function" ? est(index) : est;
  }, []);

  const measureLayout = useCallback(() => {
    const list = listRef.current;
    if (!list) return;
    // keep-alive 隐藏页签（display:none / [hidden]）下 rect 会塌陷成 0x0，
    // 若继续计算会把 listTop 误写成负值并在滚动其他页签时白白重渲染。
    if (
      Boolean(list.closest("[hidden]")) ||
      (typeof getComputedStyle === "function" && getComputedStyle(list).display === "none")
    ) {
      return;
    }
    const scrollParent = findScrollParent(list);
    const listRect = list.getBoundingClientRect();
    if (scrollParent) {
      const parentRect = scrollParent.getBoundingClientRect();
      applyLayout({
        scrollTop: scrollParent.scrollTop,
        viewportHeight: scrollParent.clientHeight,
        listTop: listRect.top - parentRect.top + scrollParent.scrollTop,
      });
    } else {
      const scrollTop = readWindowScroll();
      applyLayout({
        scrollTop,
        viewportHeight:
          (typeof window !== "undefined" ? window.innerHeight : 0) || DEFAULT_VIEWPORT_HEIGHT,
        listTop: listRect.top + scrollTop,
      });
    }
  }, [applyLayout]);

  const adjustScroll = useCallback((delta: number) => {
    if (delta === 0) return;
    const list = listRef.current;
    if (!list) return;
    const scrollParent = findScrollParent(list);
    if (scrollParent) {
      scrollParent.scrollTop += delta;
    } else {
      writeWindowScroll(readWindowScroll() + delta);
    }
    setLayout((prev) => ({ ...prev, scrollTop: prev.scrollTop + delta }));
  }, []);

  const updateHeight = useCallback(
    (key: string, height: number) => {
      if (!Number.isFinite(height) || height <= 0) return;
      const prev = heightsRef.current.get(key);
      if (prev !== undefined && Math.abs(prev - height) < 0.5) return;
      const index = keyToIndexRef.current.get(key) ?? -1;
      const oldHeight = prev ?? (index >= 0 ? estimateFor(index) : height);
      heightsRef.current.set(key, height);
      // 视口上方的行（含 overscan）高度变化会把下方内容顶走；补偿滚动偏移保持视口稳定。
      if (index >= 0 && index < rangeRef.current.firstVisible) {
        adjustScroll(height - oldHeight);
      }
      if (bumpScheduledRef.current) return;
      bumpScheduledRef.current = true;
      bumpCancelRef.current = scheduleFrame(() => {
        bumpScheduledRef.current = false;
        bumpCancelRef.current = null;
        setHeightVersion((v) => v + 1);
      });
    },
    [adjustScroll, estimateFor]
  );

  const ensureObserver = useCallback(() => {
    if (observerRef.current || typeof ResizeObserver === "undefined") {
      return observerRef.current;
    }
    observerRef.current = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const rowKey = keyByElementRef.current.get(entry.target);
        if (!rowKey) continue;
        const target = entry.target as HTMLElement;
        const borderBox = entry.borderBoxSize?.[0];
        const height = borderBox ? borderBox.blockSize : target.getBoundingClientRect().height;
        updateHeight(rowKey, height);
      }
    });
    return observerRef.current;
  }, [updateHeight]);

  const getRowRef = useCallback(
    (key: string) => {
      const cache = rowRefCallbacksRef.current;
      const cached = cache.get(key);
      if (cached) return cached;
      const callback = (el: HTMLElement | null) => {
        const prev = elementsRef.current.get(key);
        if (prev && prev !== el) {
          observerRef.current?.unobserve(prev);
          keyByElementRef.current.delete(prev);
          elementsRef.current.delete(key);
        }
        if (!el) return;
        elementsRef.current.set(key, el);
        keyByElementRef.current.set(el, key);
        if (!virtualizedRef.current || fixedHeight) return;
        ensureObserver()?.observe(el);
        const height = el.getBoundingClientRect().height;
        if (height > 0) updateHeight(key, height);
      };
      cache.set(key, callback);
      return callback;
    },
    [ensureObserver, fixedHeight, updateHeight]
  );

  useEffect(() => {
    if (!virtualized || fixedHeight) {
      observerRef.current?.disconnect();
      observerRef.current = null;
      return;
    }
    const observer = ensureObserver();
    if (!observer) return;
    for (const [key, el] of elementsRef.current) {
      observer.observe(el);
      const height = el.getBoundingClientRect().height;
      if (height > 0) updateHeight(key, height);
    }
  }, [virtualized, fixedHeight, ensureObserver, updateHeight]);

  const offsets = useMemo(() => {
    void heightVersion;
    const arr = new Array<number>(count + 1);
    arr[0] = 0;
    for (let i = 0; i < count; i += 1) {
      const measured = heightsRef.current.get(keys[i]);
      const est = typeof estimateHeight === "function" ? estimateHeight(i) : estimateHeight;
      arr[i + 1] = arr[i] + (measured ?? est);
    }
    return arr;
  }, [keys, count, estimateHeight, heightVersion]);
  offsetsRef.current = offsets;

  let start = 0;
  let end = count;
  let firstVisible = 0;
  if (virtualized && count > 0) {
    const viewportHeight = layout.viewportHeight || DEFAULT_VIEWPORT_HEIGHT;
    const relativeScroll = layout.scrollTop - layout.listTop;
    const visibleStart = Math.max(0, relativeScroll);
    const visibleEnd = Math.max(0, relativeScroll + viewportHeight);
    const total = offsets[count];
    if (visibleEnd <= 0) {
      start = 0;
      firstVisible = 0;
      end = Math.min(count, overscan * 2);
    } else if (visibleStart >= total) {
      start = Math.max(0, count - overscan * 2);
      firstVisible = count;
      end = count;
    } else {
      let lo = 0;
      let hi = count - 1;
      while (lo < hi) {
        const mid = (lo + hi) >> 1;
        if (offsets[mid + 1] <= visibleStart) lo = mid + 1;
        else hi = mid;
      }
      const first = lo;
      firstVisible = first;
      lo = first;
      hi = count - 1;
      while (lo < hi) {
        const mid = (lo + hi + 1) >> 1;
        if (offsets[mid] < visibleEnd) lo = mid;
        else hi = mid - 1;
      }
      const last = lo;
      start = Math.max(0, first - overscan);
      end = Math.min(count, last + 1 + overscan);
    }
  }
  rangeRef.current = { start, end, firstVisible };

  const totalHeight = offsets[count] ?? 0;
  const topSpacer = virtualized ? (offsets[start] ?? 0) : 0;
  const bottomSpacer = virtualized ? totalHeight - (offsets[end] ?? totalHeight) : 0;

  useEffect(() => {
    if (!virtualized) return;
    const list = listRef.current;
    if (!list) return;
    const scrollParent = findScrollParent(list);
    const target: EventTarget = scrollParent ?? window;
    let cancelFrame: (() => void) | null = null;
    const onScroll = () => {
      if (cancelFrame) return;
      cancelFrame = scheduleFrame(() => {
        cancelFrame = null;
        measureLayout();
      });
    };
    measureLayout();
    target.addEventListener("scroll", onScroll, { passive: true });
    window.addEventListener("resize", onScroll);
    let ro: ResizeObserver | null = null;
    if (typeof ResizeObserver !== "undefined") {
      ro = new ResizeObserver(onScroll);
      ro.observe(list);
      if (scrollParent) ro.observe(scrollParent);
    }
    return () => {
      cancelFrame?.();
      target.removeEventListener("scroll", onScroll);
      window.removeEventListener("resize", onScroll);
      ro?.disconnect();
    };
  }, [virtualized, measureLayout, count]);

  useLayoutEffect(() => {
    if (!virtualized) return;
    measureLayout();
  }, [virtualized, count, measureLayout]);

  useEffect(() => {
    return () => {
      bumpCancelRef.current?.();
      bumpCancelRef.current = null;
      observerRef.current?.disconnect();
      observerRef.current = null;
    };
  }, []);

  const scrollToIndex = useCallback(
    (index: number, align: "start" | "center" | "nearest" = "nearest") => {
      const list = listRef.current;
      if (!list || count === 0) return;
      const clamped = Math.max(0, Math.min(count - 1, index));
      const currentOffsets = offsetsRef.current;
      const rowTop = currentOffsets[clamped] ?? 0;
      const rowHeight = (currentOffsets[clamped + 1] ?? rowTop) - rowTop;
      const scrollParent = findScrollParent(list);
      const listRect = list.getBoundingClientRect();
      let currentScroll: number;
      let viewportHeight: number;
      let listTop: number;
      if (scrollParent) {
        const parentRect = scrollParent.getBoundingClientRect();
        currentScroll = scrollParent.scrollTop;
        viewportHeight = scrollParent.clientHeight || DEFAULT_VIEWPORT_HEIGHT;
        listTop = listRect.top - parentRect.top + currentScroll;
      } else {
        currentScroll = readWindowScroll();
        viewportHeight =
          (typeof window !== "undefined" ? window.innerHeight : 0) || DEFAULT_VIEWPORT_HEIGHT;
        listTop = listRect.top + currentScroll;
      }
      const rowStart = listTop + rowTop;
      const rowEnd = rowStart + rowHeight;
      let target: number;
      if (align === "start") {
        target = rowStart - 8;
      } else if (align === "center") {
        target = rowStart - (viewportHeight - rowHeight) / 2;
      } else if (rowStart < currentScroll) {
        target = rowStart - 8;
      } else if (rowEnd > currentScroll + viewportHeight) {
        target = rowEnd - viewportHeight + 8;
      } else {
        return;
      }
      target = Math.max(0, target);
      if (scrollParent) {
        scrollParent.scrollTop = target;
      } else {
        writeWindowScroll(target);
      }
      applyLayout({ scrollTop: target, viewportHeight, listTop });
    },
    [applyLayout, count]
  );

  return {
    listRef,
    virtualized,
    start,
    end,
    firstVisible,
    topSpacer,
    bottomSpacer,
    offsets,
    getRowRef,
    scrollToIndex,
    adjustScroll,
  };
}
