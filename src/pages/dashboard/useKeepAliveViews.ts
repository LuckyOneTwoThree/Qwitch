import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";

/**
 * 主视图保活与滚动位置恢复。
 *
 * 访问过的分区保持挂载、切走只隐藏；切换时保存离开视图的滚动位置并恢复目标视图。
 */
export function useKeepAliveViews(viewKey: string, scrollRef: RefObject<HTMLElement | null>) {
  const [visitedViews, setVisitedViews] = useState<ReadonlySet<string>>(
    () => new Set([viewKey])
  );

  useEffect(() => {
    setVisitedViews((prev) => {
      if (prev.has(viewKey)) return prev;
      const next = new Set(prev);
      next.add(viewKey);
      return next;
    });
  }, [viewKey]);

  const scrollTopByViewRef = useRef<Record<string, number>>({});
  const lastViewKeyRef = useRef<string>(viewKey);
  const currentViewKeyRef = useRef<string>(viewKey);
  currentViewKeyRef.current = viewKey;

  // 实时记录当前视图的滚动偏移，避免视图切换后新内容变短被浏览器先 clamp 到 0。
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const onScroll = () => {
      scrollTopByViewRef.current[currentViewKeyRef.current] = el.scrollTop;
    };
    el.addEventListener("scroll", onScroll, { passive: true });
    return () => el.removeEventListener("scroll", onScroll);
  }, [scrollRef]);

  useLayoutEffect(() => {
    const el = scrollRef.current;
    const prevKey = lastViewKeyRef.current;
    if (prevKey !== viewKey) {
      if (el) {
        el.scrollTop = scrollTopByViewRef.current[viewKey] ?? 0;
      }
      lastViewKeyRef.current = viewKey;
    }
  }, [scrollRef, viewKey]);

  const isPaneMounted = (pane: string) => viewKey === pane || visitedViews.has(pane);
  return { isPaneMounted };
}
