import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  AlertTriangle,
  CheckCircle2,
  FolderOpen,
  Info,
  ShieldAlert,
  Upload,
} from "lucide-react";
import { Modal, ModalBody, ModalFooter, ModalHeader } from "../ui/Modal";
import { SegmentedControl } from "../ui/SegmentedControl";
import { useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import type {
  ApplyBackupResult,
  BackupConflictStrategy,
  BackupPreviewReport,
} from "../../types/backup";

/**
 * 导入备份（三步流程）
 * ---------------------------------------------------------------------------
 * 此前三段 UI 靠「整块替换」切换，用户不知道自己在第几步；
 * 冲突策略用 .chip（无 role/aria-pressed，读屏念不出单选语义）；
 * 预览区是六七个叠起来的彩色盒子，主次不清。
 *
 * 现在：
 *   - 顶部固定三步 stepper，当前步高亮，已完成步可回退
 *   - 冲突策略改 SegmentedControl（radiogroup + 方向键）
 *   - 预览区重排为「摘要指标 + 提示清单」两层结构
 */

type Step = "file" | "preview" | "done";

function Stepper({
  current,
  onStepClick,
}: {
  current: Step;
  onStepClick: (step: Step) => void;
}) {
  const { t } = useI18n();
  const steps: { id: Step; label: string }[] = [
    { id: "file", label: t("backup.stepSelectFile") },
    { id: "preview", label: t("backup.stepPreview") },
    { id: "done", label: t("backup.stepApply") },
  ];
  const currentIndex = steps.findIndex((s) => s.id === current);

  return (
    <ol className="mt-4 flex items-center gap-1.5" aria-label={t("backup.stepsAria")}>
      {steps.map((step, idx) => {
        const isDone = idx < currentIndex;
        const isCurrent = idx === currentIndex;
        const reachable = idx <= currentIndex;
        return (
          <li key={step.id} className="flex min-w-0 flex-1 items-center gap-1.5">
            <button
              type="button"
              disabled={!reachable}
              onClick={() => onStepClick(step.id)}
              aria-current={isCurrent ? "step" : undefined}
              className={`flex min-w-0 items-center gap-1.5 text-[11px] transition ${
                isCurrent
                  ? "font-semibold text-brand-700 dark:text-brand-300"
                  : isDone
                    ? "text-zinc-600 hover:text-zinc-900 dark:text-zinc-300 dark:hover:text-zinc-50"
                    : "cursor-default text-zinc-400 dark:text-zinc-600"
              }`}
            >
              <span
                className={`flex h-4.5 w-4.5 shrink-0 items-center justify-center rounded-full border text-[10px] font-semibold tabular-nums ${
                  isCurrent
                    ? "border-brand-500 bg-brand-500 text-white dark:border-brand-400 dark:bg-brand-400 dark:text-zinc-950"
                    : isDone
                      ? "border-brand-500/40 bg-brand-500/12 text-brand-700 dark:border-brand-400/40 dark:bg-brand-400/12 dark:text-brand-300"
                      : "border-zinc-300 text-zinc-400 dark:border-zinc-700 dark:text-zinc-600"
                }`}
              >
                {isDone ? <CheckCircle2 className="h-2.5 w-2.5" aria-hidden="true" /> : idx + 1}
              </span>
              <span className="truncate">{step.label}</span>
            </button>
            {idx < steps.length - 1 && (
              <span
                aria-hidden="true"
                className={`h-px w-3 shrink-0 transition-colors ${
                  idx < currentIndex ? "bg-brand-500/40" : "bg-zinc-200 dark:bg-zinc-700"
                }`}
              />
            )}
          </li>
        );
      })}
    </ol>
  );
}

function NoticeCard({
  tone,
  icon,
  children,
}: {
  tone: "warn" | "info" | "neutral";
  icon: React.ReactNode;
  children: React.ReactNode;
}) {
  const toneClass =
    tone === "warn"
      ? "border-amber-500/30 bg-amber-500/[0.07] text-amber-900 dark:border-amber-400/25 dark:bg-amber-400/[0.08] dark:text-amber-200"
      : tone === "info"
        ? "border-brand-500/30 bg-brand-500/[0.06] text-brand-900 dark:border-brand-400/25 dark:bg-brand-400/[0.08] dark:text-brand-200"
        : "border-zinc-200 bg-zinc-50/70 text-zinc-700 dark:border-zinc-700 dark:bg-zinc-800/40 dark:text-zinc-300";
  return (
    <div className={`flex items-start gap-2 rounded-card border px-3 py-2.5 text-xs ${toneClass}`}>
      <span className="mt-0.5 shrink-0">{icon}</span>
      <div className="min-w-0 flex-1">{children}</div>
    </div>
  );
}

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

  const step: Step = doneResult ? "done" : preview ? "preview" : "file";

  return (
    <Modal
      open={open}
      onClose={resetAndClose}
      labelledBy="import-backup-title"
      disableClose={busy}
      flush
      maxWidthClass="max-w-lg"
    >
      <ModalHeader
        id="import-backup-title"
        title={t("backup.importTitle")}
        icon={<Upload className="h-4 w-4" aria-hidden="true" />}
        iconTone="brand"
        onClose={resetAndClose}
        closeDisabled={busy}
        closeLabel={t("common.close")}
      />

      <div className="border-b border-zinc-200/70 px-5 py-2.5 dark:border-white/[0.07]">
        <Stepper
          current={step}
          onStepClick={(target) => {
            if (doneResult) return;
            if (target === "file") {
              setPreview(null);
              setDoneResult(null);
            } else if (target === "preview" && preview) {
              setDoneResult(null);
            }
          }}
        />
      </div>

      {doneResult ? (
        <>
          <ModalBody className="space-y-3">
            <NoticeCard tone="info" icon={<CheckCircle2 className="h-4 w-4" aria-hidden="true" />}>
              <div className="font-semibold">{t("backup.importDoneTitle")}</div>
              <p className="mt-1">
                {t("backup.importDoneSummary", {
                  imported: doneResult.importedAccounts,
                  overwritten: doneResult.overwrittenAccounts,
                  skipped: doneResult.skippedAccounts,
                  api: doneResult.importedApiProviders,
                  pools: doneResult.importedPools,
                })}
              </p>
              {doneResult.rollbackBackupPath && (
                <p className="mt-1 text-[11px] opacity-80">
                  {t("backup.rollbackPathNote", { path: doneResult.rollbackBackupPath })}
                </p>
              )}
            </NoticeCard>

            {doneResult.needsReauthAccounts.length > 0 && (
              <NoticeCard tone="warn" icon={<AlertTriangle className="h-4 w-4" aria-hidden="true" />}>
                {t("backup.needsReauthNote", {
                  labels: doneResult.needsReauthAccounts.map((a) => a.label).join(", "),
                })}
              </NoticeCard>
            )}

            {doneResult.externalPluginHints.length > 0 && (
              <NoticeCard tone="neutral" icon={<Info className="h-4 w-4" aria-hidden="true" />}>
                {t("backup.externalPluginsNote", {
                  plugins: doneResult.externalPluginHints.join(", "),
                })}
              </NoticeCard>
            )}
          </ModalBody>

          <ModalFooter>
            <button type="button" onClick={resetAndClose} className="btn btn-md btn-primary">
              {t("common.done")}
            </button>
          </ModalFooter>
        </>
      ) : !preview ? (
        <form onSubmit={handlePreview} className="flex min-h-0 flex-1 flex-col">
          <ModalBody className="space-y-4">
          <div>
            <label
              htmlFor="import-backup-file"
              className="mb-1.5 block text-xs font-medium text-zinc-700 dark:text-zinc-300"
            >
              {t("backup.importSelectFile")}
            </label>
            <div className="flex gap-2">
              <input
                id="import-backup-file"
                type="text"
                readOnly
                value={filePath}
                placeholder={t("backup.importFilePlaceholder")}
                className="field-input min-w-0 flex-1 truncate font-mono"
              />
              <button
                type="button"
                onClick={() => void handlePickFile()}
                className="btn btn-sm btn-secondary inline-flex shrink-0 items-center gap-1.5"
              >
                <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
                {t("backup.browseBtn")}
              </button>
            </div>
          </div>

          <div>
            <label
              htmlFor="import-backup-pass"
              className="mb-1.5 block text-xs font-medium text-zinc-700 dark:text-zinc-300"
            >
              {t("backup.importPassphrase")}
            </label>
            <input
              id="import-backup-pass"
              type="password"
              value={passphrase}
              onChange={(e) => setPassphrase(e.target.value)}
              autoComplete="current-password"
              className="field-input w-full font-mono"
              placeholder="••••••••"
            />
          </div>

          {error && (
            <div className="rounded-card border border-rose-500/30 bg-rose-500/[0.08] px-3 py-2 text-xs text-rose-700 dark:border-rose-400/25 dark:bg-rose-400/[0.08] dark:text-rose-300">
              {error}
            </div>
          )}

          </ModalBody>

          <ModalFooter>
            <button type="button" disabled={busy} onClick={resetAndClose} className="btn btn-md btn-secondary">
              {t("common.cancel")}
            </button>
            <button
              type="submit"
              disabled={busy || !filePath.trim() || !passphrase}
              className="btn btn-md btn-primary"
            >
              {busy ? t("backup.previewing") : t("backup.importPreviewBtn")}
            </button>
          </ModalFooter>
        </form>
      ) : (
        <>
          <ModalBody className="space-y-3">
          {/* 摘要层：把散落的统计收成一组可扫读的指标 */}
          <div className="rounded-card border border-zinc-200 bg-zinc-50/70 p-3 dark:border-zinc-700 dark:bg-zinc-800/40">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-xs font-medium text-zinc-800 dark:text-zinc-200">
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
            <dl className="mt-2.5 grid grid-cols-2 gap-x-3 gap-y-2 sm:grid-cols-4">
              {[
                { label: t("backup.previewNewAcc"), value: preview.newAccountsCount, tone: "text-brand-700 dark:text-brand-300" },
                { label: t("backup.previewConflictAcc"), value: preview.conflictAccountsCount, tone: "text-amber-700 dark:text-amber-300" },
                { label: t("backup.previewNewApi"), value: preview.newApiProvidersCount, tone: "text-zinc-700 dark:text-zinc-200" },
                { label: t("backup.previewNewPool"), value: preview.newPoolsCount, tone: "text-zinc-700 dark:text-zinc-200" },
              ].map((item) => (
                <div key={item.label} className="min-w-0">
                  <dt className="truncate text-[11px] text-zinc-500 dark:text-zinc-400">
                    {item.label}
                  </dt>
                  <dd className={`text-sm font-semibold tabular-nums ${item.tone}`}>{item.value}</dd>
                </div>
              ))}
            </dl>
          </div>

          {/* 提示层：把「要用户做决定/需要注意」的事集中列出 */}
          <div className="space-y-2">
            {(preview.includesLargeSnapshots ||
              (preview.backupFileSizeBytes ?? 0) > 64 * 1024 * 1024) && (
              <NoticeCard tone="warn" icon={<AlertTriangle className="h-4 w-4" aria-hidden="true" />}>
                {t("backup.largeSnapshotImportWarn", {
                  size: Math.max(
                    1,
                    Math.round((preview.backupFileSizeBytes ?? 0) / (1024 * 1024))
                  ),
                })}
              </NoticeCard>
            )}

            {preview.downgradedToCrossMachine && (
              <NoticeCard tone="warn" icon={<AlertTriangle className="h-4 w-4" aria-hidden="true" />}>
                {t("backup.downgradedWarn")}
              </NoticeCard>
            )}

            {preview.gatewayPortConflict && preview.backupGatewayPort != null && (
              <NoticeCard tone="warn" icon={<ShieldAlert className="h-4 w-4" aria-hidden="true" />}>
                {t("backup.portConflictWarn", { port: preview.backupGatewayPort })}
              </NoticeCard>
            )}

            {preview.emptyDedicatedPoolsToMerge.length > 0 && (
              <NoticeCard tone="info" icon={<Info className="h-4 w-4" aria-hidden="true" />}>
                {t("backup.emptyPoolsMergeNote", {
                  pools: preview.emptyDedicatedPoolsToMerge.join(", "),
                })}
              </NoticeCard>
            )}

            {preview.needsReauthAccounts.length > 0 && (
              <NoticeCard tone="warn" icon={<AlertTriangle className="h-4 w-4" aria-hidden="true" />}>
                {t("backup.needsReauthNote", {
                  labels: preview.needsReauthAccounts.map((a) => a.label).join(", "),
                })}
              </NoticeCard>
            )}

            {preview.coldSwitchRebindAccounts.length > 0 && (
              <NoticeCard tone="neutral" icon={<Info className="h-4 w-4" aria-hidden="true" />}>
                {t("backup.coldSwitchNote", {
                  labels: preview.coldSwitchRebindAccounts.map((a) => a.label).join(", "),
                })}
              </NoticeCard>
            )}

            {preview.externalPluginHints.length > 0 && (
              <NoticeCard tone="neutral" icon={<Info className="h-4 w-4" aria-hidden="true" />}>
                {t("backup.externalPluginsNote", {
                  plugins: preview.externalPluginHints.join(", "),
                })}
              </NoticeCard>
            )}
          </div>

          {preview.conflictAccountsCount > 0 && (
            <div>
              <div className="mb-1.5 text-xs font-medium text-zinc-700 dark:text-zinc-300">
                {t("backup.conflictStrategyLabel")}
              </div>
              {/* 冲突策略是「二选一」而非「可多选」：
                  用 radiogroup 语义（SegmentedControl）而不是 chip，
                  读屏才能正确播报为单选组，方向键也能在组内移动。 */}
              <SegmentedControl
                ariaLabel={t("backup.conflictStrategyLabel")}
                value={strategy}
                onChange={(v) => setStrategy(v as BackupConflictStrategy)}
                options={[
                  { value: "skip", label: t("backup.strategySkip") },
                  { value: "overwrite", label: t("backup.strategyOverwrite") },
                ]}
              />
              {strategy === "overwrite" && (
                <p className="mt-1.5 flex items-start gap-1.5 text-[11px] text-amber-700 dark:text-amber-300">
                  <AlertTriangle className="mt-0.5 h-3 w-3 shrink-0" aria-hidden="true" />
                  <span>{t("backup.strategyOverwriteWarn")}</span>
                </p>
              )}
            </div>
          )}

          {error && (
            <div className="rounded-card border border-rose-500/30 bg-rose-500/[0.08] px-3 py-2 text-xs text-rose-700 dark:border-rose-400/25 dark:bg-rose-400/[0.08] dark:text-rose-300">
              {error}
            </div>
          )}
          </ModalBody>

          <ModalFooter>
            <button
              type="button"
              disabled={busy}
              onClick={() => setPreview(null)}
              className="btn btn-md btn-secondary"
            >
              {t("backup.backBtn")}
            </button>
            <button
              type="button"
              disabled={busy}
              onClick={() => void handleApply()}
              className={
                strategy === "overwrite" && preview.conflictAccountsCount > 0
                  ? "btn btn-md btn-warn"
                  : "btn btn-md btn-primary"
              }
            >
              {busy ? t("backup.applying") : t("backup.importApplyBtn")}
            </button>
          </ModalFooter>
        </>
      )}
    </Modal>
  );
}
