import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { KeyRound, ShieldCheck, X } from "lucide-react";
import { Modal } from "../ui/Modal";
import { useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import type { BackupMode, ExportBackupResult } from "../../types/backup";

function generateStrongPassphrase(length = 20): string {
  const chars = "ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789!@#$%^&*-_";
  const bytes = new Uint8Array(length);
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (b) => chars[b % chars.length]).join("");
}

function scorePassphrase(pass: string): 0 | 1 | 2 | 3 {
  if (pass.length < 8) return 0;
  let kinds = 0;
  if (/[a-z]/.test(pass)) kinds += 1;
  if (/[A-Z]/.test(pass)) kinds += 1;
  if (/[0-9]/.test(pass)) kinds += 1;
  if (/[^a-zA-Z0-9]/.test(pass)) kinds += 1;
  if (pass.length >= 14 && kinds >= 3) return 3;
  if (pass.length >= 10 && kinds >= 2) return 2;
  return 1;
}

export function ExportBackupModal({
  open,
  onClose,
  onSuccess,
}: {
  open: boolean;
  onClose: () => void;
  onSuccess: (result: ExportBackupResult) => void;
}) {
  const { t } = useI18n();
  const [mode, setMode] = useState<BackupMode>("migration");
  const [includeLargeSnapshots, setIncludeLargeSnapshots] = useState(false);
  const [freezeAfterExport, setFreezeAfterExport] = useState(true);
  const [passphrase, setPassphrase] = useState("");
  const [confirmPassphrase, setConfirmPassphrase] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const strength = scorePassphrase(passphrase);
  const mismatch = confirmPassphrase.length > 0 && passphrase !== confirmPassphrase;
  const canSubmit = !busy && passphrase.length >= 8 && passphrase === confirmPassphrase;

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!canSubmit) return;
    setError(null);
    setBusy(true);
    try {
      const pickedPath = await invoke<string | null>("pick_backup_save_path");
      if (!pickedPath) {
        setBusy(false);
        return;
      }
      const res = await invoke<ExportBackupResult>("export_encrypted_backup", {
        filePath: pickedPath,
        mode,
        includeLargeSnapshots: mode === "disaster_recovery" ? includeLargeSnapshots : false,
        passphrase,
        freezeAfterExport: mode === "migration" ? freezeAfterExport : false,
      });
      setPassphrase("");
      setConfirmPassphrase("");
      onSuccess(res);
      onClose();
    } catch (err) {
      setError(localizeBackendError(String(err)));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal
      open={open}
      onClose={busy ? () => {} : onClose}
      labelledBy="export-backup-title"
      disableClose={busy}
      maxWidthClass="max-w-lg"
    >
      <div className="flex items-start justify-between gap-3">
        <div className="flex items-center gap-2.5">
          <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-indigo-50 text-indigo-600 dark:bg-indigo-500/15 dark:text-indigo-400">
            <ShieldCheck className="h-5 w-5" aria-hidden="true" />
          </div>
          <div>
            <h2 id="export-backup-title" className="text-base font-semibold text-zinc-900 dark:text-zinc-100">
              {t("backup.exportTitle")}
            </h2>
            <p className="text-xs text-zinc-500 dark:text-zinc-400">{t("backup.exportSubtitle")}</p>
          </div>
        </div>
        <button
          type="button"
          disabled={busy}
          onClick={onClose}
          className="rounded-lg p-1 text-zinc-400 hover:bg-zinc-100 hover:text-zinc-600 dark:hover:bg-zinc-800 dark:hover:text-zinc-200"
          aria-label={t("common.close")}
        >
          <X className="h-4 w-4" />
        </button>
      </div>

      <form onSubmit={handleSubmit} className="mt-4 space-y-4">
        <div>
          <div className="mb-1.5 text-xs font-medium text-zinc-700 dark:text-zinc-300">
            {t("backup.modeLabel")}
          </div>
          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            <button
              type="button"
              onClick={() => {
                setMode("migration");
                setFreezeAfterExport(true);
              }}
              className={`rounded-xl border p-3 text-left transition ${
                mode === "migration"
                  ? "border-indigo-500 bg-indigo-50/70 dark:border-indigo-400 dark:bg-indigo-500/10"
                  : "border-zinc-200 hover:border-zinc-300 dark:border-zinc-700 dark:hover:border-zinc-600"
              }`}
            >
              <div className="text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                {t("backup.modeMigration")}
              </div>
              <p className="mt-1 text-[11px] leading-relaxed text-zinc-500 dark:text-zinc-400">
                {t("backup.modeMigrationDesc")}
              </p>
            </button>
            <button
              type="button"
              onClick={() => setMode("disaster_recovery")}
              className={`rounded-xl border p-3 text-left transition ${
                mode === "disaster_recovery"
                  ? "border-indigo-500 bg-indigo-50/70 dark:border-indigo-400 dark:bg-indigo-500/10"
                  : "border-zinc-200 hover:border-zinc-300 dark:border-zinc-700 dark:hover:border-zinc-600"
              }`}
            >
              <div className="text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                {t("backup.modeDisaster")}
              </div>
              <p className="mt-1 text-[11px] leading-relaxed text-zinc-500 dark:text-zinc-400">
                {t("backup.modeDisasterDesc")}
              </p>
            </button>
          </div>
        </div>

        {mode === "migration" ? (
          <label className="flex items-start gap-2 rounded-xl border border-amber-200/80 bg-amber-50/70 px-3 py-2.5 text-xs text-amber-900 dark:border-amber-500/30 dark:bg-amber-500/10 dark:text-amber-200">
            <input
              type="checkbox"
              className="mt-0.5 rounded border-amber-400"
              checked={freezeAfterExport}
              onChange={(e) => setFreezeAfterExport(e.target.checked)}
            />
            <span>{t("backup.freezeAfterExport")}</span>
          </label>
        ) : (
          <label className="flex items-start gap-2 rounded-xl border border-zinc-200 bg-zinc-50/70 px-3 py-2.5 text-xs text-zinc-700 dark:border-zinc-700 dark:bg-zinc-800/40 dark:text-zinc-300">
            <input
              type="checkbox"
              className="mt-0.5 rounded border-zinc-400"
              checked={includeLargeSnapshots}
              onChange={(e) => setIncludeLargeSnapshots(e.target.checked)}
            />
            <span>{t("backup.includeLargeSnapshots")}</span>
          </label>
        )}

        <div className="space-y-2.5">
          <div className="flex items-center justify-between">
            <label htmlFor="backup-passphrase" className="text-xs font-medium text-zinc-700 dark:text-zinc-300">
              {t("backup.passphraseLabel")}
            </label>
            <button
              type="button"
              onClick={() => {
                const generated = generateStrongPassphrase();
                setPassphrase(generated);
                setConfirmPassphrase(generated);
              }}
              className="inline-flex items-center gap-1 text-[11px] font-medium text-indigo-600 hover:text-indigo-500 dark:text-indigo-400"
            >
              <KeyRound className="h-3 w-3" />
              {t("backup.generatePassphrase")}
            </button>
          </div>
          <input
            id="backup-passphrase"
            type="password"
            value={passphrase}
            onChange={(e) => setPassphrase(e.target.value)}
            autoComplete="new-password"
            className="field-input w-full"
            placeholder="••••••••"
          />
          {passphrase.length > 0 && (
            <div className="flex items-center gap-2">
              <div className="flex flex-1 gap-1">
                {[1, 2, 3].map((lvl) => (
                  <div
                    key={lvl}
                    className={`h-1.5 flex-1 rounded-full ${
                      strength >= lvl
                        ? lvl === 3
                          ? "bg-emerald-500"
                          : lvl === 2
                            ? "bg-amber-500"
                            : "bg-rose-500"
                        : "bg-zinc-200 dark:bg-zinc-700"
                    }`}
                  />
                ))}
              </div>
              <span className="text-[11px] text-zinc-500 dark:text-zinc-400">
                {strength === 3
                  ? t("backup.strengthStrong")
                  : strength === 2
                    ? t("backup.strengthMedium")
                    : t("backup.strengthWeak")}
              </span>
            </div>
          )}

          <div>
            <label htmlFor="backup-passphrase-confirm" className="mb-1 block text-xs font-medium text-zinc-700 dark:text-zinc-300">
              {t("backup.passphraseConfirmLabel")}
            </label>
            <input
              id="backup-passphrase-confirm"
              type="password"
              value={confirmPassphrase}
              onChange={(e) => setConfirmPassphrase(e.target.value)}
              autoComplete="new-password"
              className="field-input w-full"
              placeholder="••••••••"
            />
            {mismatch && (
              <p className="mt-1 text-[11px] text-rose-500">{t("backup.passphraseMismatch")}</p>
            )}
          </div>
        </div>

        {error && (
          <div className="rounded-xl border border-rose-200 bg-rose-50 px-3 py-2 text-xs text-rose-700 dark:border-rose-500/30 dark:bg-rose-500/10 dark:text-rose-300">
            {error}
          </div>
        )}

        <div className="flex justify-end gap-2 pt-1">
          <button type="button" disabled={busy} onClick={onClose} className="btn btn-sm btn-secondary">
            {t("common.cancel")}
          </button>
          <button type="submit" disabled={!canSubmit} className="btn btn-sm btn-primary">
            {busy ? t("backup.exporting") : t("backup.exportSubmit")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
