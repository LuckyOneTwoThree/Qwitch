import type { ReactNode } from "react";

/**
 * 空态（EmptyState）
 * ---------------------------------------------------------------------------
 * 「暂无数据」不该只是一行居中灰字。它必须回答两个问题之一：
 *   1. 为什么没有？（无数据 / 筛选后为空 / 尚未运行 / 加载失败）
 *   2. 接下来怎么办？（给一条明确的下一步）
 *
 * 此前用量面板的空态是 `<div className="py-10 text-center text-xs text-zinc-400">`，
 * 用户既不知道为什么空，也无从下手。这里把结构固化：
 * 图标 → 标题 → 说明 → 可选行动按钮。
 */
export function EmptyState({
  icon,
  title,
  description,
  action,
  className = "",
}: {
  icon?: ReactNode;
  title: ReactNode;
  description?: ReactNode;
  action?: ReactNode;
  className?: string;
}) {
  return (
    <div className={`empty-state ${className}`.trim()} role="status">
      {icon != null && <div className="empty-state-icon">{icon}</div>}
      <p className="empty-state-title">{title}</p>
      {description != null && <p className="empty-state-desc">{description}</p>}
      {action != null && <div className="mt-1.5">{action}</div>}
    </div>
  );
}
