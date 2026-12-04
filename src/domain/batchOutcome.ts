/** 批量任务终态归类：失败（有异常/失败）、全部跳过（无一成功）、成功。
 *
 *  归类优先采信后端随终态事件下发的 `outcome`（`BatchOutcome`）；仅在缺失时（旧后端、
 *  tray 预览、mock 路径）回退到摘要文案解析。
 *
 *  历史回归：这里的 `isRefresh` 分支曾直接短路返回 success，导致批量查额有账号失败、
 *  甚至任务 panic，横幅仍显示绿色 ✅「批量任务已完成」。查额与领取的摘要格式一致
 *  （「成功 N 个，跳过 M 个，异常 K 个」），没有理由两套判定。
 */
export type BatchOutcomeKind = "success" | "failure" | "all-skipped";

export function batchOutcome(
  statusLine: string,
  explicitOutcome?: BatchOutcomeKind
): BatchOutcomeKind {
  if (explicitOutcome) return explicitOutcome;
  // 兼容三语摘要：不能只认中文「异常/失败」，否则英文与繁中会被误判为成功。
  if (
    /异常\s+[1-9]/.test(statusLine) ||
    statusLine.includes("失败") ||
    statusLine.includes("失敗") ||
    /failed\s+[1-9]/i.test(statusLine)
  ) {
    return "failure";
  }
  const succeeded = Number(
    statusLine.match(/成功\s+(\d+)/)?.[1] ??
      statusLine.match(/succeeded\s+(\d+)/i)?.[1] ??
      1
  );
  const skipped = Number(
    statusLine.match(/跳过\s+(\d+)/)?.[1] ??
      statusLine.match(/跳過\s+(\d+)/)?.[1] ??
      statusLine.match(/skipped\s+(\d+)/i)?.[1] ??
      0
  );
  if (succeeded === 0 && skipped > 0) {
    return "all-skipped";
  }
  return "success";
}
