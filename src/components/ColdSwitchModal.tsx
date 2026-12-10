import { useId } from "react";
import { CheckCircle2, Loader2, X } from "lucide-react";
import { useFeedback, useQwitch } from "../context/QwitchContext";
import { getToolBrandMeta } from "../domain/toolRegistry";
import { ToolBrandIcon } from "./ToolBrandIcon";
import { Modal } from "./ui/Modal";
import { useI18n } from "../i18n";
import { accountDisplayLabel } from "../domain/accountLabel";

const SWITCH_STEPS: Array<{ key: "closing" | "writing" | "launching"; labelKey: "switch.step.closing" | "switch.step.writing" | "switch.step.launching" }> = [
  { key: "closing", labelKey: "switch.step.closing" },
  { key: "writing", labelKey: "switch.step.writing" },
  { key: "launching", labelKey: "switch.step.launching" },
];

const PHASE_RANK: Record<string, number> = {
  closing: 0,
  writing: 1,
  launching: 2,
  done: 3,
};

const STEP_TEXT_KEY: Record<string, "switch.phase.closing" | "switch.phase.writing" | "switch.phase.launching" | "switch.phase.done"> = {
  closing: "switch.phase.closing",
  writing: "switch.phase.writing",
  launching: "switch.phase.launching",
  done: "switch.phase.done",
};

export function ColdSwitchModal() {
  const { cancelColdSwitch, confirmColdSwitch, adapters } = useQwitch();
  const { switchDialog } = useFeedback();
  const { t } = useI18n();
  const titleId = useId();
  const isOpen = Boolean(switchDialog.account);
  const isProcessing = switchDialog.phase !== "confirm";
  const isDone = switchDialog.phase === "done";

  if (!switchDialog.account) return null;

  const brand = getToolBrandMeta(switchDialog.account.toolId, adapters);
  const currentRank = PHASE_RANK[switchDialog.phase] ?? 0;

  return (
    <Modal
      open={isOpen}
      onClose={cancelColdSwitch}
      labelledBy={titleId}
      disableClose={isProcessing && !isDone}
      maxWidthClass="max-w-md"
    >
      <div className="flex items-start justify-between gap-3">
        <div className="flex min-w-0 items-center gap-3">
          <ToolBrandIcon toolId={switchDialog.account.toolId} size="md" decorative />
          <div className="min-w-0">
            <h3 id={titleId} className="text-sm font-semibold text-zinc-900 dark:text-zinc-100">
              {t("switch.title", { brand: brand.name })}
            </h3>
            <p className="mt-0.5 truncate text-xs text-zinc-600 dark:text-zinc-400">
              {t("switch.target", { label: accountDisplayLabel(switchDialog.account, t, adapters), uid: switchDialog.account.uidMasked })}
            </p>
          </div>
        </div>
        {(!isProcessing || isDone) && (
          <button
            type="button"
            onClick={cancelColdSwitch}
            aria-label={t("switch.closeAria")}
            className="btn btn-icon btn-ghost shrink-0"
          >
            <X className="h-4 w-4" aria-hidden="true" />
          </button>
        )}
      </div>

      {!isProcessing ? (
        <>
          {switchDialog.isClientRunning !== false ? (
            <div className="mt-4 rounded-xl border border-amber-500/25 bg-amber-500/5 p-3 text-xs leading-relaxed text-zinc-700 dark:text-zinc-300">
              {t("switch.runningWarn", { brand: brand.name })}
              <strong className="mt-1 block font-medium text-amber-700 dark:text-amber-400">
                {t("switch.runningWarnBold")}
              </strong>
            </div>
          ) : (
            <div className="mt-4 rounded-xl border border-zinc-200 bg-zinc-50 p-3 text-xs leading-relaxed text-zinc-700 dark:border-zinc-800 dark:bg-zinc-800/60 dark:text-zinc-300">
              {t("switch.notRunningInfo", { brand: brand.name })}
            </div>
          )}

          <div className="mt-5 flex justify-end gap-2">
            <button
              type="button"
              onClick={cancelColdSwitch}
              className="btn btn-md btn-secondary shrink-0 whitespace-nowrap"
            >
              {t("common.cancel")}
            </button>
            <button
              type="button"
              onClick={() => void confirmColdSwitch()}
              className="btn btn-md btn-primary shrink-0 whitespace-nowrap"
            >
              {switchDialog.isClientRunning !== false ? t("switch.confirmKill") : t("switch.confirmLaunch")}
            </button>
          </div>
        </>
      ) : (
        <div className="mt-5 space-y-3 rounded-xl bg-zinc-50 p-4 dark:bg-zinc-800/70">
          <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
            {SWITCH_STEPS.map((st, idx) => {
              const skipped = st.key === "closing" && switchDialog.isClientRunning === false;
              const done = !skipped && (currentRank > idx || isDone);
              const active = !skipped && currentRank === idx && !isDone;
              return (
                <div
                  key={st.key}
                  className={`flex items-center gap-1.5 rounded-lg border px-2.5 py-1.5 text-xs font-medium ${
                    done
                      ? "border-brand-500/30 tone-brand"
                      : active
                        ? "border-zinc-900/20 bg-white text-zinc-900 shadow-2xs dark:border-zinc-600 dark:bg-zinc-900 dark:text-zinc-100"
                        : "border-zinc-200/70 text-zinc-500 dark:border-zinc-700/70 dark:text-zinc-400"
                  }`}
                >
                  {done ? (
                    <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-brand-600 dark:text-brand-400" aria-hidden="true" />
                  ) : active ? (
                    <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" aria-hidden="true" />
                  ) : (
                    <span className="flex h-3.5 w-3.5 shrink-0 items-center justify-center rounded-full bg-zinc-200 text-label-xs text-zinc-700 dark:bg-zinc-700 dark:text-zinc-200">
                      {idx + 1}
                    </span>
                  )}
                  <span className="truncate">{t(st.labelKey)}{skipped ? t("switch.step.skipped") : ""}</span>
                </div>
              );
            })}
          </div>
          <div className="flex items-center justify-between gap-2">
            <div
              role="status"
              aria-live="polite"
              className="flex min-w-0 items-center gap-2 text-xs font-medium text-zinc-700 dark:text-zinc-200"
            >
              {isDone ? (
                <CheckCircle2 className="h-4 w-4 shrink-0 text-brand-600 dark:text-brand-400" aria-hidden="true" />
              ) : (
                <Loader2 className="h-4 w-4 shrink-0 animate-spin text-zinc-500" aria-hidden="true" />
              )}
              <span>{t(STEP_TEXT_KEY[switchDialog.phase] ?? "switch.phase.done")}</span>
            </div>
            {isDone && (
              <button
                type="button"
                onClick={cancelColdSwitch}
                className="btn btn-xs btn-primary shrink-0"
              >
                {t("common.done")}
              </button>
            )}
          </div>
        </div>
      )}
    </Modal>
  );
}
