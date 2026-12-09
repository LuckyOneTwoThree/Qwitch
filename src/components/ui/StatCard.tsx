import type { ReactNode } from "react";
import { MetricValue } from "./MetricValue";

/**
 * 指标卡（StatCard）
 * ---------------------------------------------------------------------------
 * 仪表盘与用量面板的 KPI 卡共用同一套排版刻度：
 *   标题行（可带图标）→ 主数值 → 辅助说明 → 迷你趋势条
 *
 * 为什么不直接用 .surface-card + 手写 class：
 *   此前每个页面各写一套「surface-card p-4 + text-2xl font-semibold」，
 *   于是数值字号、行距、图标底色在不同页面互不一致——
 *   同一个「Token 总量」在用量面板是 24px，在别处是 20px。
 *   把刻度固化进基元后，改一处即全站生效。
 *
 * 数值用 MetricValue（GSAP count-up）：后台刷新后数字会跳变，
 * 突变容易被误读成「记错了」，补间让变化被看见。
 */
export function StatCard({
  label,
  icon,
  value,
  format,
  /** 有单位的数值（如 "12.3ms"）走这里；与 value 二选一 */
  display,
  hint,
  hintTone = "neutral",
  badge,
  children,
  interactive = false,
  className = "",
}: {
  label: ReactNode;
  icon?: ReactNode;
  /** 数值型主指标，走 count-up 补间 */
  value?: number;
  format?: (n: number) => string;
  /** 直接给定的展示文本（不参与补间），如 "—"、"100%" */
  display?: ReactNode;
  hint?: ReactNode;
  hintTone?: "neutral" | "warn" | "danger" | "info";
  badge?: ReactNode;
  children?: ReactNode;
  interactive?: boolean;
  className?: string;
}) {
  const hintToneClass =
    hintTone === "warn"
      ? "text-amber-700 dark:text-amber-300"
      : hintTone === "danger"
        ? "text-rose-700 dark:text-rose-300"
        : hintTone === "info"
          ? "text-sky-700 dark:text-sky-300"
          : "";

  return (
    <div
      data-stat-card
      className={`stat-card ${interactive ? "stat-card-interactive" : ""} ${className}`.trim()}
    >
      <div className="stat-label">
        <span className="min-w-0 truncate">{label}</span>
        {badge != null && <span className="shrink-0">{badge}</span>}
        {icon != null && <span className="shrink-0">{icon}</span>}
      </div>

      <div className="flex items-baseline gap-1.5">
        {display != null ? (
          <span className="stat-value">{display}</span>
        ) : (
          <span className="stat-value">
            <MetricValue value={value ?? 0} format={format} />
          </span>
        )}
      </div>

      {hint != null && (
        <p className={`stat-hint ${hintToneClass}`.trim()}>{hint}</p>
      )}
      {children}
    </div>
  );
}
