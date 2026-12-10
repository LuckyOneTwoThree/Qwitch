import { useRef } from "react";
import { useRovingTablist } from "./useRovingTablist";
import { useSlidingIndicator } from "./useSlidingIndicator";

export interface SegmentedOption {
  value: string;
  label: React.ReactNode;
  /** 标签左侧的图标 */
  icon?: React.ReactNode;
  /** 右侧附加的计数/徽标 */
  badge?: React.ReactNode;
  disabled?: boolean;
}

/**
 * 分段控件（单选）。
 *
 * 项目里此前有四套各自实现的分段控件：设置页的主题/语言选择、路由页的状态筛选、
 * 日志页的作用域切换、仪表盘的视图模式。它们的问题各不相同但根因相同——
 * 各自手写轨道与选中态，于是：
 *   1. 语义错位：用 role="group" + aria-pressed 表达「单选」，
 *      读屏会念成四个互相独立的开关按钮，而不是一个单选组。
 *   2. 视觉不统一：有的选中态硬切（各按钮自己画底色），有的用滑动指示器。
 *      设置页的标签栏就在滑动，而紧邻其下的主题选择器却是硬切。
 *   3. 键盘导航不一致：只有部分实现接了方向键。
 *
 * 这里收敛成一个组件：
 *   - 语义用 role="radiogroup" + role="radio" + aria-checked（ARIA APG 单选组模式）
 *   - 方向键 / Home / End 在组内循环移动，复用 useRovingTablist
 *   - 选中态用滑动的白色指示器（useSlidingIndicator），切换是平移而非硬切
 *
 * 注意 radiogroup 的一个约束：Tab 键只应进入组内一次（落在选中项上），
 * 之后用方向键切换——这正是 useRovingTablist 的行为，与 APG 一致。
 */
export function SegmentedControl({
  options,
  value,
  onChange,
  ariaLabel,
  className = "",
  itemClassName = "",
  size = "md",
  /** 无障碍描述：用于说明这组控件「选的是什么」 */
  ariaDescribedBy,
}: {
  options: SegmentedOption[];
  value: string;
  onChange: (next: string) => void;
  ariaLabel: string;
  className?: string;
  itemClassName?: string;
  size?: "sm" | "md";
  ariaDescribedBy?: string;
}) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const enabledValues = options.filter((o) => !o.disabled).map((o) => o.value);
  const { onKeyDown, tabIndexFor, focusTab } = useRovingTablist(
    enabledValues,
    value,
    onChange,
    containerRef
  );
  const indicator = useSlidingIndicator(containerRef, value);

  const sizeClass =
    size === "sm"
      ? { track: "h-7", item: "text-label-xs px-2" }
      : { track: "h-8", item: "text-xs px-2.5" };

  return (
    <div
      ref={containerRef}
      role="radiogroup"
      aria-label={ariaLabel}
      aria-describedby={ariaDescribedBy}
      onKeyDown={onKeyDown}
      className={`segmented-track relative inline-flex shrink-0 items-center ${sizeClass.track} ${className}`}
    >
      {/* 滑动的选中指示器：一次只渲染一个，用 transform 平移到位。
          走 .slide-indicator 基元（transform 定位 + width 过渡），
          与设置页标签栏、视图模式切换共用同一套动效参数。 */}
      {indicator.ready && (
        <span
          aria-hidden="true"
          className="slide-indicator rounded-md bg-white shadow-2xs dark:bg-zinc-700"
          style={
            {
              top: 2,
              bottom: 2,
              "--slide-w": `${indicator.width}px`,
              "--slide-x": `${indicator.left}px`,
            } as React.CSSProperties
          }
        />
      )}
      {options.map((option) => {
        const active = option.value === value;
        return (
          <button
            key={option.value}
            type="button"
            role="radio"
            aria-checked={active}
            disabled={option.disabled}
            data-tab-key={option.value}
            tabIndex={tabIndexFor(option.value)}
            onClick={() => {
              // focusTab 内部会同时做两件事：把焦点移到该项 + 触发 onSelect。
              // 这里不要再单独调 onChange——否则一次点击会触发两次回调，
              // 对「切换即写盘」的场景（如主题/语言选择）意味着重复保存。
              focusTab(option.value);
            }}
            className={`relative z-1 inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-md font-medium transition-colors disabled:cursor-not-allowed disabled:opacity-45 ${sizeClass.item} ${
              active
                ? "text-zinc-900 dark:text-zinc-50"
                : "text-zinc-600 hover:text-zinc-900 dark:text-zinc-400 dark:hover:text-zinc-100"
            } ${itemClassName}`}
          >
            <span className="inline-flex items-center gap-1">
              {option.icon}
              <span>{option.label}</span>
            </span>
            {option.badge != null && (
              <span className="text-label-xs tabular-nums opacity-70">{option.badge}</span>
            )}
          </button>
        );
      })}
    </div>
  );
}
