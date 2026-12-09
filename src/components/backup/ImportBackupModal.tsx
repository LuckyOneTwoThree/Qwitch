import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { AlertTriangle, CheckCircle2, FolderOpen, Upload, X } from "lucide-react";
import { Modal } from "../ui/Modal";
import { useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import type {
  ApplyBackupResult,
  BackupConflictStrategy,
  BackupPreviewReport,
} from "../../types/backup";

export function ImportBackupModal({
  open,
  onClose,
  onSuccess,
}: {
  open: boolean;
  onClose: () => void;
  onSuccess: (result: ApplyBackupResult) => void;
}) {
  const { t } = useI18n();
  const [filePath, setFilePath] = useState("");
  const [passphrase, setPassphrase] = useState("");
  const [preview, setPreview] = useState<BackupPreviewReport | null>(null);
  const [strategy, setStrategy] = useState<BackupConflictStrategy>("skip");
  const [doneResult, setDoneResult] = useState<ApplyBackupResult | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const resetAndClose = () => {
    if (busy) return;
    setFilePath("");
    setPassphrase("");
    setPreview(null);
    setStrategy("skip");
    setDoneResult(null);
    setError(null);
    onClose();
  };

  const handlePickFile = async () => {
    setError(null);
    try {
      const picked = await invoke<string | null>("pick_file", {
        extensions: ["qwitch-backup"],
      });
      if (picked) {
        setFilePath(picked);
        setPreview(null);
      }
    } catch (err) {
      setError(localizeBackendError(String(err)));
    }
  };

  const handlePreview = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!filePath.trim() || !passphrase) return;
    setError(null);
    setBusy(true);
    try {
      const report = await invoke<BackupPreviewReport>("preview_encrypted_backup", {
        filePath,
        passphrase,
      });
      setPreview(report);
    } catch (err) {
      setError(localizeBackendError(String(err)));
    } finally {
      setBusy(false);
    }
  };

  const handleApply = async () => {
    if (!preview || busy) return;
    setError(null);
    setBusy(true);
    try {
      const res = await invoke<ApplyBackupResult>("apply_encrypted_backup", {
        filePath,
        passphrase,
        conflictStrategy: strategy,
      });
      setPassphrase("");
      setDoneResult(res);
      onSuccess(res);
    } catch (err) {
      setError(localizeBackendError(String(err)));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal
      open={open}
      onClose={resetAndClose}
      labelledBy="import-backup-title"
      disableClose={busy}
      maxWidthClass="max-w-lg"
    >
      <div className="flex items-start justify-between gap-3">
        <div className="flex items-center gap-2.5">
          <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-emerald-50 text-emerald-600 dark:bg-emerald-500/15 dark:text-emerald-400">
            <Upload className="h-5 w-5" aria-hidden="true" />
          </div>
          <div>
            <h2 id="import-backup-title" className="text-base font-semibold text-zinc-900 dark:text-zinc-100">
              {t("backup.importTitle")}
            </h2>
          </div>
        </div>
        <button
          type="button"
          disabled={busy}
          onClick={resetAndClose}
          className="rounded-lg p-1 text-zinc-400 hover:bg-zinc-100 hover:text-zinc-600 dark:hover:bg-zinc-800 dark:hover:text-zinc-200"
          aria-label={t("common.close")}
        >
          <X className="h-4 w-4" />
        </button>
      </div>

      {doneResult ? (
        <div className="mt-4 space-y-3">
          <div className="flex items-start gap-2.5 rounded-xl border border-emerald-200 bg-emerald-50 p-3 text-xs text-emerald-900 dark:border-emerald-500/30 dark:bg-emerald-500/10 dark:text-emerald-200">
            <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0 text-emerald-600 dark:text-emerald-400" />
            <div className="space-y-1">
              <div className="font-semibold">{t("backup.importDoneTitle")}</div>
              <p>
                {t("backup.importDoneSummary", {
                  imported: doneResult.importedAccounts,
                  overwritten: doneResult.overwrittenAccounts,
                  skipped: doneResult.skippedAccounts,
                  api: doneResult.importedApiProviders,
                  pools: doneResult.importedPools,
                })}
              </p>
              {doneResult.rollbackBackupPath && (
                <p className="text-[11px] opacity-80">
                  {t("backup.rollbackPathNote", { path: doneResult.rollbackBackupPath })}
                </p>
              )}
            </div>
          </div>

          {doneResult.needsReauthAccounts.length > 0 && (
            <div className="rounded-xl border border-amber-200 bg-amber-50 p-3 text-xs text-amber-900 dark:border-amber-500/30 dark:bg-amber-500/10 dark:text-amber-200">
              {t("backup.needsReauthNote", {
                labels: doneResult.needsReauthAccounts.map((a) => a.label).join(", "),
              })}
            </div>
          )}

          {doneResult.externalPluginHints.length > 0 && (
            <div className="rounded-xl border border-zinc-200 bg-zinc-50 p-3 text-xs text-zinc-700 dark:border-zinc-700 dark:bg-zinc-800/40 dark:text-zinc-300">
              {t("backup.externalPluginsNote", {
                plugins: doneResult.externalPluginHints.join(", "),
              })}
            </div>
          )}

          <div className="flex justify-end pt-1">
            <button type="button" onClick={resetAndClose} className="btn btn-sm btn-primary">
              {t("common.done")}
            </button>
          </div>
        </div>
      ) : !preview ? (
        <form onSubmit={handlePreview} className="mt-4 space-y-4">
          <div>
            <label className="mb-1.5 block text-xs font-medium text-zinc-700 dark:text-zinc-300">
              {t("backup.importSelectFile")}
            </label>
            <div className="flex gap-2">
              <input
                type="text"
                readOnly
                value={filePath}
                placeholder={t("backup.importFilePlaceholder")}
                className="field-input flex-1"
              />
              <button type="button" onClick={handlePickFile} className="btn btn-sm btn-secondary inline-flex items-center gap-1.5">
                <FolderOpen className="h-3.5 w-3.5" />
                {t("backup.browseBtn")}
              </button>
            </div>
          </div>

          <div>
            <label htmlFor="import-backup-pass" className="mb-1.5 block text-xs font-medium text-zinc-700 dark:text-zinc-300">
              {t("backup.importPassphrase")}
            </label>
            <input
              id="import-backup-pass"
              type="password"
              value={passphrase}
              onChange={(e) => setPassphrase(e.target.value)}
              autoComplete="current-password"
              className="field-input w-full"
              placeholder="••••••••"
            />
          </div>

          {error && (
            <div className="rounded-xl border border-rose-200 bg-rose-50 px-3 py-2 text-xs text-rose-700 dark:border-rose-500/30 dark:bg-rose-500/10 dark:text-rose-300">
              {error}
            </div>
          )}

          <div className="flex justify-end gap-2 pt-1">
            <button type="button" disabled={busy} onClick={resetAndClose} className="btn btn-sm btn-secondary">
              {t("common.cancel")}
            </button>
            <button
              type="submit"
              disabled={busy || !filePath.trim() || !passphrase}
              className="btn btn-sm btn-primary"
            >
              {busy ? t("backup.previewing") : t("backup.importPreviewBtn")}
            </button>
          </div>
        </form>
      ) : (
        <div className="mt-4 space-y-3">
          <div className="rounded-xl border border-zinc-200 bg-zinc-50/80 p-3 text-xs dark:border-zinc-700 dark:bg-zinc-800/40">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="font-medium text-zinc-800 dark:text-zinc-200">
                {t("backup.previewSummary", {
                  os: preview.sourceOs,
                  version: preview.appVersion,
                  time: preview.createdAt.slice(0, 19).replace("T", " "),
                })}
              </span>
              <span className={`badge ${preview.isSameMachine ? "badge-success" : "badge-warn"}`}>
                {preview.isSameMachine ? t("backup.sameMachineBadge") : t("backup.crossMachineBadge")}
              </span>
            </div>
            <p className="mt-1.5 text-zinc-600 dark:text-zinc-400">
              {t("backup.previewStats", {
                newAcc: preview.newAccountsCount,
                conflictAcc: preview.conflictAccountsCount,
                newApi: preview.newApiProvidersCount,
                newPool: preview.newPoolsCount,
              })}
            </p>
          </div>

          {preview.downgradedToCrossMachine && (
            <div className="flex items-start gap-2 rounded-xl border border-amber-200 bg-amber-50 p-2.5 text-xs text-amber-900 dark:border-amber-500/30 dark:bg-amber-500/10 dark:text-amber-200">
              <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
              <span>{t("backup.downgradedWarn")}</span>
            </div>
          )}

          {preview.emptyDedicatedPoolsToMerge.length > 0 && (
            <div className="rounded-xl border border-indigo-200 bg-indigo-50/70 p-2.5 text-xs text-indigo-900 dark:border-indigo-500/30 dark:bg-indigo-500/10 dark:text-indigo-200">
              {t("backup.emptyPoolsMergeNote", {
                pools: preview.emptyDedicatedPoolsToMerge.join(", "),
              })}
            </div>
          )}

          {preview.needsReauthAccounts.length > 0 && (
            <div className="rounded-xl border border-amber-200 bg-amber-50/70 p-2.5 text-xs text-amber-900 dark:border-amber-500/30 dark:bg-amber-500/10 dark:text-amber-200">
              {t("backup.needsReauthNote", {
                labels: preview.needsReauthAccounts.map((a) => a.label).join(", "),
              })}
            </div>
          )}

          {preview.coldSwitchRebindAccounts.length > 0 && (
            <div className="rounded-xl border border-zinc-200 bg-zinc-50 p-2.5 text-xs text-zinc-700 dark:border-zinc-700 dark:bg-zinc-800/40 dark:text-zinc-300">
              {t("backup.coldSwitchNote", {
                labels: preview.coldSwitchRebindAccounts.map((a) => a.label).join(", "),
              })}
            </div>
          )}

          {preview.gatewayPortConflict && preview.backupGatewayPort != null && (
            <div className="rounded-xl border border-amber-200 bg-amber-50/70 p-2.5 text-xs text-amber-900 dark:border-amber-500/30 dark:bg-amber-500/10 dark:text-amber-200">
              {t("backup.portConflictWarn", { port: preview.backupGatewayPort })}
            </div>
          )}

          {preview.externalPluginHints.length > 0 && (
            <div className="rounded-xl border border-zinc-200 bg-zinc-50 p-2.5 text-xs text-zinc-700 dark:border-zinc-700 dark:bg-zinc-800/40 dark:text-zinc-300">
              {t("backup.externalPluginsNote", {
                plugins: preview.externalPluginHints.join(", "),
              })}
            </div>
          )}

          <div>
            <div className="mb-1.5 text-xs font-medium text-zinc-700 dark:text-zinc-300">
              {t("backup.conflictStrategyLabel")}
            </div>
            <div className="flex gap-2">
              <button
                type="button"
                onClick={() => setStrategy("skip")}
                className={`chip flex-1 justify-center ${strategy === "skip" ? "chip-active" : ""}`}
              >
                {t("backup.strategySkip")}
              </button>
              <button
                type="button"
                onClick={() => setStrategy("overwrite")}
                className={`chip flex-1 justify-center ${strategy === "overwrite" ? "chip-active" : ""}`}
              >
                {t("backup.strategyOverwrite")}
              </button>
            </div>
          </div>

          {error && (
            <div className="rounded-xl border border-rose-200 bg-rose-50 px-3 py-2 text-xs text-rose-700 dark:border-rose-500/30 dark:bg-rose-500/10 dark:text-rose-300">
              {error}
            </div>
          )}

          <div className="flex justify-end gap-2 pt-1">
            <button type="button" disabled={busy} onClick={() => setPreview(null)} className="btn btn-sm btn-secondary">
              {t("backup.backBtn")}
            </button>
            <button type="button" disabled={busy} onClick={handleApply} className="btn btn-sm btn-primary">
              {busy ? t("backup.applying") : t("backup.importApplyBtn")}
            </button>
          </div>
        </div>
      )}
    </Modal>
  );
}
