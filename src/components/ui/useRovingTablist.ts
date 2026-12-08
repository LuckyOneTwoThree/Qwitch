import { useCallback, useRef, type RefObject } from "react";

/**
 * Roving Tabindex —— ARIA APG 的 Tab 模式规范。
 *
 * 规范要求：一个 tablist 内只有当前选中的 tab 处于 Tab 序列中（tabIndex=0），
 * 其余为 -1；用户用方向键在 tab 间移动，焦点随之移动。
 * 这样键盘用户按一次 Tab 就能进入 tablist，然后用方向键在内部导航，
 * 而不是需要按 N 次 Tab 逐个穿过所有标签。
 *
 * 项目里此前有三套 tablist（Agent 工具栏、Agent 二级 Tab、设置页），
 * 其中只有设置页做了完整的键盘导航。此 hook 统一三处行为。
 *
 * @param tabIds      当前 tab 的标识序列，顺序即方向键的导航顺序
 * @param activeId    当前选中的 tab 标识
 * @param onSelect    选中变化回调
 * @param containerRef 可选：复用已有的容器 ref（例如滑动指示器需要测量同一个节点）
 */
export function useRovingTablist(
  tabIds: readonly string[],
  activeId: string,
  onSelect: (id: string) => void,
  containerRef?: RefObject<HTMLElement | null>
) {
  const internalRef = useRef<HTMLElement | null>(null);
  const listRef = containerRef ?? internalRef;

  /** 把焦点移到指定 tab 并同步选中态 */
  const focusTab = useCallback(
    (id: string) => {
      const list = listRef.current;
      if (!list) {
        onSelect(id);
        return;
      }
      // CSS.escape 并非所有环境都存在（jsdom 没有，个别旧 WebView 也可能缺）。
      // useSlidingIndicator 里已有同样的兜底，这里保持一致，避免在测试环境
      // 或受限运行时里抛 "Cannot read properties of undefined (reading 'escape')"。
      const escaped =
        typeof CSS !== "undefined" && typeof CSS.escape === "function"
          ? CSS.escape(id)
          : id.replace(/["\\]/g, "\\$&");
      const el = list.querySelector<HTMLElement>(`[data-tab-key="${escaped}"]`);
      if (el) {
        el.focus();
      }
      onSelect(id);
    },
    [onSelect, listRef]
  );

  /**
   * 挂在 tablist 容器上的 onKeyDown。
   * Home/End 跳首尾，方向键在同排 tab 间循环移动。
   */
  const onKeyDown = useCallback(
    (e: React.KeyboardEvent<HTMLElement>) => {
      if (tabIds.length === 0) return;
      const currentIndex = tabIds.indexOf(activeId);
      if (currentIndex === -1) return;

      let nextIndex: number | null = null;
      switch (e.key) {
        case "ArrowRight":
        case "ArrowDown":
          nextIndex = (currentIndex + 1) % tabIds.length;
          break;
        case "ArrowLeft":
        case "ArrowUp":
          nextIndex = (currentIndex - 1 + tabIds.length) % tabIds.length;
          break;
        case "Home":
          nextIndex = 0;
          break;
        case "End":
          nextIndex = tabIds.length - 1;
          break;
        default:
          return;
      }
      e.preventDefault();
      focusTab(tabIds[nextIndex]);
    },
    [tabIds, activeId, focusTab]
  );

  /** 选中 tab 的 tabIndex：只有它可被 Tab 键抵达 */
  const tabIndexFor = useCallback(
    (id: string) => (id === activeId ? 0 : -1),
    [activeId]
  );

  return { listRef, onKeyDown, focusTab, tabIndexFor };
}
