/**
 * 骨架屏基元（Skeleton）
 * ---------------------------------------------------------------------------
 * 「加载中」如果只是把旧数据留着不动（用量面板此前就是：
 * 请求发出前 KPI 显示 0、成功率显示 100%），用户会读到
 * 「没有请求」这个假结论。骨架屏明确表达「正在取，还没拿到」。
 *
 * 用法：
 *   <Skeleton className="h-4 w-40" />            // 单条
 *   <Skeleton.Text lines={3} />                    // 多行文本
 *   <Skeleton.Block className="h-36 w-full" />     // 块级
 */
export function Skeleton({
  className = "",
  rounded = "rounded",
}: {
  className?: string;
  rounded?: string;
}) {
  return <div className={`skeleton ${rounded} ${className}`.trim()} aria-hidden="true" />;
}

export function SkeletonText({
  lines = 3,
  className = "",
}: {
  lines?: number;
  className?: string;
}) {
  return (
    <div className={`space-y-2 ${className}`.trim()} aria-hidden="true">
      {Array.from({ length: lines }, (_, i) => (
        <Skeleton
          key={i}
          className={`h-3 ${i === lines - 1 ? "w-2/3" : "w-full"}`}
          rounded="rounded-full"
        />
      ))}
    </div>
  );
}
