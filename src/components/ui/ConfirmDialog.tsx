import { useId, useRef, useState, type ReactNode, type RefObject } from "react";
import { AlertTriangle, Loader2 } from "lucide-react";
import { Modal, ModalBody, ModalFooter, ModalHeader } from "./Modal";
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
      flush
      tone={danger ? "danger" : "warn"}
      maxWidthClass="max-w-md"
    >
      <ModalHeader
        id={titleId}
        title={title}
        description={description}
        descriptionId={descId}
        icon={<AlertTriangle className="h-4 w-4" aria-hidden="true" />}
        iconTone={danger ? "danger" : "warn"}
        onClose={onCancel}
        closeDisabled={submitting}
        closeLabel={t("confirm.closeAria")}
        compact
      />

      {extra ? <ModalBody className="pt-2 pb-4">{extra}</ModalBody> : <div className="h-3" />}

      <ModalFooter>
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
      </ModalFooter>
    </Modal>
  );
}
