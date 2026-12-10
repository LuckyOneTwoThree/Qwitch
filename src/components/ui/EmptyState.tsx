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
 *
 * 作为全站基元，它必须能撑住所有调用场景，因此：
 *   - 图标容器尺寸由 .empty-state-icon 固定（2.25rem 方块），
 *     但图标本身尺寸交给调用方（不同场景的图标笔画粗细不同）；
 *   - 说明文字宽度由 .empty-state-desc 限幅，长文案不会撑破卡片；
 *   - 行动按钮留白比正文大一档，让「下一步」成为视觉落点。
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
      {icon != null && (
        <div className="empty-state-icon" aria-hidden="true">
          {icon}
        </div>
      )}
      <p className="empty-state-title">{title}</p>
      {description != null && <p className="empty-state-desc">{description}</p>}
      {action != null && <div className="mt-2">{action}</div>}
    </div>
  );
}
