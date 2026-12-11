import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Check, Copy, Eye, EyeOff, KeyRound, ShieldCheck, X } from "lucide-react";
import { Modal } from "../ui/Modal";
import { useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import { useFeedback } from "../../context/QwitchContext";
import type { BackupMode, ExportBackupResult } from "../../types/backup";

function generateStrongPassphrase(length = 20): string {
  const chars = "ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789!@#$%^&*-_";
  const bytes = new Uint8Array(length);
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (b) => chars[b % chars.length]).join("");
}

/** 0=太弱 1=弱 2=中 3=强 */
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
  const { showToast } = useFeedback();
  const [mode, setMode] = useState<BackupMode>("migration");
  const [includeLargeSnapshots, setIncludeLargeSnapshots] = useState(false);
  const [freezeAfterExport, setFreezeAfterExport] = useState(true);
  const [passphrase, setPassphrase] = useState("");
  const [confirmPassphrase, setConfirmPassphrase] = useState("");
  const [revealed, setRevealed] = useState(false);
  const [copied, setCopied] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const strength = scorePassphrase(passphrase);
  const mismatch = confirmPassphrase.length > 0 && passphrase !== confirmPassphrase;
  const canSubmit = !busy && passphrase.length >= 8 && passphrase === confirmPassphrase;

  const handleCopy = async () => {
    if (!passphrase) return;
    try {
      await navigator.clipboard.writeText(passphrase);
      setCopied(true);
      showToast(t("common.copiedToClipboard"), "success");
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      showToast(t("backup.copyFailed"), "error");
    }
  };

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
      setRevealed(false);
      onSuccess(res);
      onClose();
    } catch (err) {
      setError(localizeBackendError(String(err)));
    } finally {
      setBusy(false);
    }
  };

  const strengthMeta = [
    { label: t("backup.strengthTooShort"), tone: "bg-zinc-300 dark:bg-zinc-700" },
    { label: t("backup.strengthWeak"), tone: "bg-rose-500" },
    { label: t("backup.strengthMedium"), tone: "bg-amber-500" },
    { label: t("backup.strengthStrong"), tone: "bg-emerald-500" },
  ][strength];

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
          <div className="flex h-9 w-9 items-center justify-center rounded-card bg-brand-500/12 text-brand-700 dark:bg-brand-400/15 dark:text-brand-300">
            <ShieldCheck className="h-5 w-5" aria-hidden="true" />
          </div>
          <div>
            <h2 id="export-backup-title" className="section-title">
              {t("backup.exportTitle")}
            </h2>
            <p className="text-[11px] text-zinc-500 dark:text-zinc-400">
              {t("backup.exportSubtitle")}
            </p>
            {/* 观测账本只带最近 90 天，这一点此前对用户完全不可见——
                换机后以为历史全丢了，或误以为备份"恢复了"早已清理过的数据。 */}
            <p className="mt-1 text-[11px] leading-relaxed text-zinc-400">
              {t("backup.usageWindowNote")}
            </p>
          </div>
        </div>
        <button
          type="button"
          disabled={busy}
          onClick={onClose}
          className="btn btn-icon btn-ghost -mr-1 -mt-1"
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
              aria-pressed={mode === "migration"}
              className={`rounded-card border p-3 text-left transition ${
                mode === "migration"
                  ? "border-brand-500 bg-brand-500/[0.07] ring-1 ring-brand-500/25"
                  : "border-zinc-200 hover:border-zinc-300 hover:bg-zinc-50 dark:border-zinc-700 dark:hover:border-zinc-600 dark:hover:bg-zinc-800/40"
              }`}
            >
              <div className="flex items-center justify-between gap-2">
                <span className="text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                  {t("backup.modeMigration")}
                </span>
                {mode === "migration" && (
                  <Check className="h-3.5 w-3.5 shrink-0 text-brand-600 dark:text-brand-400" aria-hidden="true" />
                )}
              </div>
              <p className="mt-1 text-[11px] leading-relaxed text-zinc-500 dark:text-zinc-400">
                {t("backup.modeMigrationDesc")}
              </p>
            </button>
            <button
              type="button"
              onClick={() => setMode("disaster_recovery")}
              aria-pressed={mode === "disaster_recovery"}
              className={`rounded-card border p-3 text-left transition ${
                mode === "disaster_recovery"
                  ? "border-brand-500 bg-brand-500/[0.07] ring-1 ring-brand-500/25"
                  : "border-zinc-200 hover:border-zinc-300 hover:bg-zinc-50 dark:border-zinc-700 dark:hover:border-zinc-600 dark:hover:bg-zinc-800/40"
              }`}
            >
              <div className="flex items-center justify-between gap-2">
                <span className="text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                  {t("backup.modeDisaster")}
                </span>
                {mode === "disaster_recovery" && (
                  <Check className="h-3.5 w-3.5 shrink-0 text-brand-600 dark:text-brand-400" aria-hidden="true" />
                )}
              </div>
              <p className="mt-1 text-[11px] leading-relaxed text-zinc-500 dark:text-zinc-400">
                {t("backup.modeDisasterDesc")}
              </p>
            </button>
          </div>
        </div>

        {mode === "migration" ? (
          <label className="flex items-start gap-2 rounded-card border border-amber-500/30 bg-amber-500/[0.07] px-3 py-2.5 text-xs text-amber-900 dark:border-amber-400/25 dark:bg-amber-400/[0.08] dark:text-amber-200">
            <input
              type="checkbox"
              className="mt-0.5 rounded border-amber-400"
              checked={freezeAfterExport}
              onChange={(e) => setFreezeAfterExport(e.target.checked)}
            />
            <span>{t("backup.freezeAfterExport")}</span>
          </label>
        ) : (
          <label className="flex items-start gap-2 rounded-card border border-zinc-200 bg-zinc-50/70 px-3 py-2.5 text-xs text-zinc-700 dark:border-zinc-700 dark:bg-zinc-800/40 dark:text-zinc-300">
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
          <div className="flex items-center justify-between gap-2">
            <label htmlFor="backup-passphrase" className="text-xs font-medium text-zinc-700 dark:text-zinc-300">
              {t("backup.passphraseLabel")}
            </label>
            <div className="flex items-center gap-1.5">
              <button
                type="button"
                onClick={() => {
                  const generated = generateStrongPassphrase();
                  setPassphrase(generated);
                  setConfirmPassphrase(generated);
                  setRevealed(true);
                  setCopied(false);
                }}
                className="inline-flex items-center gap-1 text-[11px] font-medium text-brand-700 transition hover:text-brand-800 dark:text-brand-300 dark:hover:text-brand-200"
              >
                <KeyRound className="h-3 w-3" aria-hidden="true" />
                {t("backup.generatePassphrase")}
              </button>
            </div>
          </div>

          {/* 口令行：显示/隐藏 + 复制。
              口令是「换机时唯一能解密备份的凭据」，此前它被写进两个
              type=password 字段后没有任何查看或复制入口——用户拿不到它，
              备份也就永远解不开。这是本次修复里优先级最高的一条。 */}
          <div className="flex items-center gap-1.5">
            <input
              id="backup-passphrase"
              type={revealed ? "text" : "password"}
              value={passphrase}
              onChange={(e) => {
                setPassphrase(e.target.value);
                setCopied(false);
              }}
              autoComplete="new-password"
              className="field-input min-w-0 flex-1 font-mono"
              placeholder="••••••••"
            />
            <button
              type="button"
              onClick={() => setRevealed((v) => !v)}
              className="btn btn-icon btn-secondary shrink-0"
              aria-label={revealed ? t("common.hidePassword") : t("common.showPassword")}
              title={revealed ? t("common.hidePassword") : t("common.showPassword")}
            >
              {revealed ? (
                <EyeOff className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <Eye className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </button>
            <button
              type="button"
              onClick={() => void handleCopy()}
              disabled={!passphrase}
              className="btn btn-icon btn-secondary shrink-0"
              aria-label={t("common.copy")}
              title={t("common.copy")}
            >
              {copied ? (
                <Check className="h-3.5 w-3.5 text-emerald-600 dark:text-emerald-400" aria-hidden="true" />
              ) : (
                <Copy className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </button>
          </div>

          {/* 口令留存提醒：导出后唯一能解密的就是它 */}
          {passphrase.length > 0 && (
            <p className="flex items-start gap-1.5 text-[11px] text-amber-700 dark:text-amber-300">
              <KeyRound className="mt-0.5 h-3 w-3 shrink-0" aria-hidden="true" />
              <span>{t("backup.passphraseKeepHint")}</span>
            </p>
          )}

          {passphrase.length > 0 && (
            <div className="flex items-center gap-2">
              <div className="flex flex-1 gap-1">
                {[1, 2, 3].map((lvl) => (
                  <div
                    key={lvl}
                    className={`h-1.5 flex-1 rounded-full transition-colors duration-200 ${
                      strength >= lvl ? strengthMeta.tone : "bg-zinc-200 dark:bg-zinc-700"
                    }`}
                  />
                ))}
              </div>
              <span
                className={`text-[11px] ${
                  strength === 3
                    ? "text-emerald-700 dark:text-emerald-300"
                    : strength >= 1
                      ? "text-amber-700 dark:text-amber-300"
                      : "text-zinc-500 dark:text-zinc-400"
                }`}
              >
                {strengthMeta.label}
              </span>
            </div>
          )}

          <div>
            <label
              htmlFor="backup-passphrase-confirm"
              className="mb-1 block text-xs font-medium text-zinc-700 dark:text-zinc-300"
            >
              {t("backup.passphraseConfirmLabel")}
            </label>
            <input
              id="backup-passphrase-confirm"
              type={revealed ? "text" : "password"}
              value={confirmPassphrase}
              onChange={(e) => setConfirmPassphrase(e.target.value)}
              autoComplete="new-password"
              className="field-input w-full font-mono"
              placeholder="••••••••"
            />
            {mismatch && (
              <p className="mt-1 text-[11px] text-rose-600 dark:text-rose-400">
                {t("backup.passphraseMismatch")}
              </p>
            )}
          </div>
        </div>

        {error && (
          <div className="rounded-card border border-rose-500/30 bg-rose-500/[0.08] px-3 py-2 text-xs text-rose-700 dark:border-rose-400/25 dark:bg-rose-400/[0.08] dark:text-rose-300">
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
