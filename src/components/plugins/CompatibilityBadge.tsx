import React from "react";
import { useI18n } from "../../i18n";
import {
  localizeCompatIssue,
  shouldDiscloseCompatIssue,
} from "../../domain/compatIssue";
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
      ? "border-emerald-500/25 tone-success"
      : report.level === "degraded"
        ? "border-amber-500/30 tone-warn"
        : "border-rose-500/30 tone-danger";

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
    .filter(shouldDiscloseCompatIssue)
    .map((i) => {
      const text = localizeCompatIssue(i);
      const head = `• ${text.title}: ${text.detail}`;
      // 有处置建议的 code 才追加一行，避免工具提示变成纯抱怨。
      return text.suggestion ? `${head}\n  → ${text.suggestion}` : head;
    });
  if (report.autoShapers.length > 0) {
    issueLines.push(t("compat.autoAdapted", { list: report.autoShapers.join(", ") }));
  }
  const tooltip = issueLines.length > 0 ? issueLines.join("\n") : t("compat.fullCompat");

  return (
    <span
      title={tooltip}
      className={`inline-flex items-center gap-1 rounded-full border font-medium whitespace-nowrap ${
        compact ? "px-1.5 py-0.5 text-label-xs" : "px-2 py-0.5 text-label-xs"
      } ${badgeStyle}`}
    >
      <span className={`h-1.5 w-1.5 rounded-full ${dotStyle}`} aria-hidden="true" />
      {label}
    </span>
  );
});
