/**
 * 用量面板的展示口径。
 *
 * 这些函数集中放在一处，而不是散落在组件里：
 * 一是它们承载的是「口径约定」而不是视觉细节，需要能被测试直接引用；
 * 二是历史上出过「同一指标在不同页面算法不同」的问题，集中定义能避免再次分叉。
 */

/**
 * 最终成功率。
 *
 * 后端的 success_count 已经包含「Failover 接管后成功」的请求
 * （success + failed = total，failover 是 success 的子集），
 * 因此 success / total 就是最终成功率，不需要再减 failover。
 *
 * @returns 0~100 的浮点值；total 为 0 时返回 null（未知，而非 100%）
 */
export function computeSuccessRate(success: number, total: number): number | null {
  if (total <= 0) return null;
  return (success / total) * 100;
}

/**
 * 成功率的展示文本。
 *
 * 关键约定：**Math.round 不能把失败信号抹掉**。
 * 真机上出现过 total=1049 / success=1044 / failed=5，
 * 成功率 99.52% 被四舍五入成 100%，5 条失败就此在界面上消失。
 * 因此只要不是真的 100%，就保留一位小数。
 */
export function formatSuccessRate(success: number, total: number): string | null {
  const rate = computeSuccessRate(success, total);
  if (rate === null) return null;
  if (rate >= 100) return "100%";
  if (Math.round(rate) === 100) return `${rate.toFixed(1)}%`;
  return `${Math.round(rate)}%`;
}
