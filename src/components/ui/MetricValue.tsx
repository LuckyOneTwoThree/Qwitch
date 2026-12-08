import { useCallback } from "react";
import { useCountUp } from "./gsap";

/**
 * 计量值：变化时从旧值补间到新值。
 *
 * 仪表盘的 KPI 条上有 4 个计数（账号总数 / 本机挂载 / 今日待领 / 待完善）。
 * 这些数字在后台刷新后会突然跳变——用户盯着某个数字时，突变容易让人
 * 以为自己记错了。用 countUp 把跳变变成一次可读的滚动，变化就被「看见」了。
 *
 * 只用于「像计量值」的整数计数，不用于展示用户输入的固定文本。
 * prefers-reduced-motion 下 useCountUp 会直接落位，不做补间。
 */
export function MetricValue({
  value,
  format,
  className,
}: {
  value: number;
  format?: (n: number) => string;
  className?: string;
}) {
  const fmt = useCallback(
    (n: number) => (format ? format(n) : String(Math.round(n))),
    [format]
  );
  const ref = useCountUp(value, fmt);

  return (
    <span ref={ref} className={className}>
      {fmt(value)}
    </span>
  );
}
