import React from "react";
import { useI18n } from "../../i18n";
import type { CompatibilityReport } from "../../types/plugin";

export const CompatibilityBadge = React.memo(function CompatibilityBadge({
  report,
  compact = true,
}: {
  report?: CompatibilityReport;
  compact?: boolean;
}) {
  const { t } = useI18n();
  if (!report) return null;

  const badgeStyle =
    report.level === "compatible"
      ? "border-emerald-500/25 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300"
      : report.level === "degraded"
        ? "border-amber-500/30 bg-amber-500/12 text-amber-800 dark:text-amber-300"
        : "border-rose-500/30 bg-rose-500/12 text-rose-700 dark:text-rose-300";

  const dotStyle =
    report.level === "compatible"
      ? "bg-emerald-500"
      : report.level === "degraded"
        ? "bg-amber-500"
        : "bg-rose-500";

  const label =
    report.level === "compatible"
      ? t("compat.compatible")
      : report.level === "degraded"
        ? t("compat.degraded")
        : t("compat.incompatible");

  const issueLines = report.issues
    .filter(
      (i) =>
        i.severity !== "auto_shaped" ||
        i.code.startsWith("OPTIONAL_") ||
        i.code === "REASONING_SIGNATURE_STRIPPED" ||
        // 跨协议工具末尾整块是 Codex 等跨协议入口的常态形态，
        // 不展示的话用户只看到「协议兼容」却不知道工具调用是整块到达的。
        i.code === "CROSS_PROTOCOL_TOOL_BLOCKED" ||
        // 出口上游自身「读全量再转换」时正文会成块到达，
        // 同样需要在徽标上如实说明，避免「协议兼容」被误读成「逐块流式」。
        // （逐帧转换开启时后端不再出这条，这里只是放行应急回滚后的披露。）
        i.code === "UPSTREAM_BUFFERS_RESPONSE"
    )
    .map((i) => `• ${i.title}: ${i.detail}`);
  if (report.autoShapers.length > 0) {
    issueLines.push(t("compat.autoAdapted", { list: report.autoShapers.join(", ") }));
  }
  const tooltip = issueLines.length > 0 ? issueLines.join("\n") : t("compat.fullCompat");

  return (
    <span
      title={tooltip}
      className={`inline-flex items-center gap-1 rounded-full border font-medium whitespace-nowrap ${
        compact ? "px-1.5 py-0.5 text-[10px]" : "px-2 py-0.5 text-[11px]"
      } ${badgeStyle}`}
    >
      <span className={`h-1.5 w-1.5 rounded-full ${dotStyle}`} aria-hidden="true" />
      {label}
    </span>
  );
});
