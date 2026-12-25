import { useEffect, useId, useState } from "react";
import { CheckCircle2, Loader2, Plug, XCircle } from "lucide-react";
import { Modal, ModalBody, ModalFooter, ModalHeader } from "../ui/Modal";
import {
  usePoolActions,
  usePoolGateway,
} from "../../context/usePoolPrototypeStore";
import { useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";

type CheckResult = { available: boolean; inUseBySelf: boolean; message: string } | null;

function parsePortInput(raw: string): number | null {
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const parsed = Number(trimmed);
  if (!Number.isSafeInteger(parsed) || parsed < 1024 || parsed > 65535) return null;
  return parsed;
}

export function GatewayPortModal({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t } = useI18n();
  const { gateway } = usePoolGateway();
  const { updateGatewayPort, checkGatewayPort } = usePoolActions();
  const titleId = useId();
  const [port, setPort] = useState(String(gateway.port));
  const [checking, setChecking] = useState(false);
  const [applying, setApplying] = useState(false);
  const [result, setResult] = useState<CheckResult>(null);

  useEffect(() => {
    if (open) {
      setPort(String(gateway.port));
      setResult(null);
    }
  }, [open, gateway.port]);

  const busy = checking || applying;
  const parsedPort = parsePortInput(port);
  const isUnchangedPort = parsedPort === gateway.port;

  const runCheck = async () => {
    if (busy) return;
    if (parsedPort === null) {
      setResult({ available: false, inUseBySelf: false, message: t("gatewayPort.rangeError") });
      return;
    }
    setChecking(true);
    try {
      setResult(await checkGatewayPort(parsedPort));
    } catch (err) {
      setResult({
        available: false,
        inUseBySelf: false,
        message: localizeBackendError(
          err instanceof Error ? err.message : t("gatewayPort.checkFailed")
        ),
      });
    } finally {
      setChecking(false);
    }
  };

  const apply = async () => {
    if (busy || isUnchangedPort) return;
    if (parsedPort === null) {
      setResult({ available: false, inUseBySelf: false, message: t("gatewayPort.rangeError") });
      return;
    }
    setApplying(true);
    try {
      const res = await updateGatewayPort(parsedPort);
      if (res.ok) {
        onClose();
      } else {
        setResult({ available: false, inUseBySelf: false, message: res.message ?? t("gatewayPort.updateFailed") });
      }
    } catch (err) {
      setResult({
        available: false,
        inUseBySelf: false,
        message: localizeBackendError(
          err instanceof Error ? err.message : t("gatewayPort.updateErrorRetry")
        ),
      });
    } finally {
      setApplying(false);
    }
  };

  const resultId = `${titleId}-result`;

  return (
    <Modal
      open={open}
      onClose={onClose}
      disableClose={applying}
      labelledBy={titleId}
      flush
      maxWidthClass="max-w-md"
    >
      <form
        className="flex min-h-0 flex-1 flex-col"
        onSubmit={(e) => {
          e.preventDefault();
          void apply();
        }}
      >
        <ModalHeader
          id={titleId}
          title={t("gatewayPort.title")}
          description={
            <>
              {t("gatewayPort.descPrefix")} <code>127.0.0.1</code>
              {t("gatewayPort.descMid")} <b>1024–65535</b>
              {t("gatewayPort.descSuffix")}
            </>
          }
          icon={<Plug className="h-4 w-4" aria-hidden="true" />}
          iconTone="brand"
          onClose={onClose}
          closeDisabled={applying}
          closeLabel={t("gatewayPort.closeAria")}
        />

        <ModalBody className="space-y-3">
          <div className="modal-section">
            <label
              htmlFor={`${titleId}-port`}
              className="mb-1.5 block text-xs font-medium text-zinc-700 dark:text-zinc-300"
            >
              {t("gatewayPort.portLabel")}
            </label>
            <div className="flex items-center gap-2">
              <input
                id={`${titleId}-port`}
                type="number"
                min={1024}
                max={65535}
                disabled={busy}
                aria-invalid={result ? !result.available : undefined}
                aria-describedby={result ? resultId : undefined}
                value={port}
                onChange={(e) => {
                  setPort(e.target.value);
                  setResult(null);
                }}
                className="field-input w-40 font-mono text-sm"
              />
              <button
                type="button"
                onClick={() => void runCheck()}
                disabled={busy}
                aria-busy={checking}
                className="btn btn-sm btn-secondary gap-1"
              >
                {checking ? <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" /> : null}
                {checking ? t("gatewayPort.checking") : t("gatewayPort.checkBtn")}
              </button>
            </div>
          </div>

          {result && (
            <div
              id={resultId}
              role={result.available ? "status" : "alert"}
              className={`flex items-start gap-2 rounded-xl border px-3 py-2 text-xs ${
                result.available
                  ? "border-emerald-500/30 tone-success"
                  : "border-rose-500/30 tone-danger"
              }`}
            >
              {result.available ? (
                <CheckCircle2 className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              ) : (
                <XCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              )}
              <span>
                {result.message}
                {result.inUseBySelf ? t("gatewayPort.inUseBySelf") : ""}
              </span>
            </div>
          )}
        </ModalBody>

        <ModalFooter>
          <button
            type="button"
            disabled={applying}
            onClick={onClose}
            className="btn btn-md btn-secondary"
          >
            {t("common.cancel")}
          </button>
          <button
            type="submit"
            disabled={busy || isUnchangedPort}
            title={isUnchangedPort ? t("gatewayPort.unchangedTitle") : undefined}
            aria-busy={applying}
            className="btn btn-md btn-primary gap-1"
          >
            {applying ? <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" /> : null}
            {applying ? t("gatewayPort.applying") : t("gatewayPort.applyBtn")}
          </button>
        </ModalFooter>
      </form>
    </Modal>
  );
}
