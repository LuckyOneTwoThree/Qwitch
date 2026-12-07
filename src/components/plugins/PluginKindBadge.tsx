import { ArrowDownLeft, ArrowLeftRight, ArrowUpRight } from "lucide-react";
import { useI18n } from "../../i18n";
import type { PluginItemDto } from "../../types/plugin";

export function PluginKindBadge({ kind }: { kind: PluginItemDto["kind"] }) {
  const { t } = useI18n();

  if (kind === "hybrid") {
    return (
      <span className="inline-flex shrink-0 items-center gap-0.5 rounded-md bg-amber-500/12 px-1.5 py-0.5 text-[10px] font-medium text-amber-800 ring-1 ring-inset ring-amber-500/25 dark:bg-amber-400/15 dark:text-amber-300 dark:ring-amber-400/25">
        <ArrowLeftRight className="h-2.5 w-2.5 shrink-0" aria-hidden="true" />
        {t("plugins.hybridBadge")}
      </span>
    );
  }

  if (kind === "ingress") {
    return (
      <span className="inline-flex shrink-0 items-center gap-0.5 rounded-md bg-sky-500/12 px-1.5 py-0.5 text-[10px] font-medium text-sky-700 ring-1 ring-inset ring-sky-500/20 dark:bg-sky-400/15 dark:text-sky-300 dark:ring-sky-400/25">
        <ArrowDownLeft className="h-2.5 w-2.5 shrink-0" aria-hidden="true" />
        {t("plugins.kindIngress")}
      </span>
    );
  }

  return (
    <span className="inline-flex shrink-0 items-center gap-0.5 rounded-md bg-emerald-500/12 px-1.5 py-0.5 text-[10px] font-medium text-emerald-700 ring-1 ring-inset ring-emerald-500/20 dark:bg-emerald-400/15 dark:text-emerald-300 dark:ring-emerald-400/25">
      <ArrowUpRight className="h-2.5 w-2.5 shrink-0" aria-hidden="true" />
      {t("plugins.kindEgress")}
    </span>
  );
}
