import { useId, useRef, useState, type ReactNode, type RefObject } from "react";
import { AlertTriangle, Loader2, X } from "lucide-react";
import { Modal } from "./Modal";
import { useI18n } from "../../i18n";

export function ConfirmDialog({
  open,
  title,
  description,
  confirmLabel,
  cancelLabel,
  danger = false,
  confirmDisabled = false,
  initialFocusRef,
  extra,
  onConfirm,
  onCancel,
}: {
  open: boolean;
  title: string;
  description: string;
  confirmLabel?: string;
  cancelLabel?: string;
  danger?: boolean;
  confirmDisabled?: boolean;
  initialFocusRef?: RefObject<HTMLElement | null>;
  /** 可选附加内容（勾选项等），插在说明与按钮之间 */
  extra?: ReactNode;
  onConfirm: () => void | Promise<void>;
  onCancel: () => void;
}) {
  const { t } = useI18n();
  const resolvedConfirmLabel = confirmLabel ?? t("confirm.defaultConfirm");
  const resolvedCancelLabel = cancelLabel ?? t("common.cancel");
  const titleId = useId();
  const descId = useId();
  const cancelRef = useRef<HTMLButtonElement | null>(null);
  const confirmRef = useRef<HTMLButtonElement | null>(null);
  const [submitting, setSubmitting] = useState(false);

  const handleConfirm = async () => {
    if (submitting || confirmDisabled) return;
    setSubmitting(true);
    try {
      await onConfirm();
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Modal
      open={open}
      onClose={onCancel}
      labelledBy={titleId}
      describedBy={descId}
      role="alertdialog"
      disableClose={submitting}
      initialFocusRef={initialFocusRef ?? (danger ? cancelRef : confirmRef)}
      maxWidthClass="max-w-md"
    >
      <div className="flex items-start justify-between gap-3">
        <div className="flex min-w-0 items-start gap-3">
          <div
            className={`flex h-9 w-9 shrink-0 items-center justify-center rounded-xl ${
              danger
                ? "tone-danger"
                : "bg-amber-500/12 text-amber-600 dark:text-amber-400"
            }`}
          >
            <AlertTriangle className="h-4 w-4" aria-hidden="true" />
          </div>
          <div className="min-w-0">
            <h3 id={titleId} className="text-sm font-semibold text-zinc-900 dark:text-zinc-100">
              {title}
            </h3>
            <p id={descId} className="mt-1 text-xs leading-relaxed text-zinc-600 dark:text-zinc-300">
              {description}
            </p>
          </div>
        </div>
        <button
          type="button"
          onClick={onCancel}
          disabled={submitting}
          aria-label={t("confirm.closeAria")}
          className="btn btn-icon btn-ghost shrink-0"
        >
          <X className="h-4 w-4" aria-hidden="true" />
        </button>
      </div>

      {extra && <div className="mt-3">{extra}</div>}

      <div className="mt-5 flex justify-end gap-2">
        <button
          ref={cancelRef}
          type="button"
          onClick={onCancel}
          disabled={submitting}
          className="btn btn-md btn-secondary shrink-0 whitespace-nowrap"
        >
          {resolvedCancelLabel}
        </button>
        <button
          ref={confirmRef}
          type="button"
          onClick={() => void handleConfirm()}
          disabled={submitting || confirmDisabled}
          className={`btn btn-md shrink-0 whitespace-nowrap ${
            danger ? "btn-danger" : "btn-primary"
          }`}
        >
          {submitting && <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />}
          {resolvedConfirmLabel}
        </button>
      </div>
    </Modal>
  );
}
