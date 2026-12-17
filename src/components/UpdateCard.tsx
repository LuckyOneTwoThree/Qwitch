import { useCallback, useEffect } from "react";
import {
  AlertCircle,
  ArrowUpRight,
  CheckCircle2,
  Download,
  Loader2,
  RefreshCw,
  Sparkles,
} from "lucide-react";
import { useFeedback, useQwitch } from "../context/QwitchContext";
import { isDemoUpdateEnabled } from "../context/useAppUpdate";
import { useUpdateActions } from "../context/useUpdateActions";
import { formatDateTime, useI18n } from "../i18n";
import { localizeBackendError } from "../i18n/backendErrors";

function formatSize(bytes?: number): string | null {
  if (!bytes || bytes <= 0) return null;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

export function UpdateCard() {
  const { isTauriRuntime } = useQwitch();
  const {
    showToast,
    updateInfo: info,
    updateChecking: checking,
    updateError: error,
    checkAppUpdate,
  } = useFeedback();
  const { t } = useI18n();
  const { installing, runPrimaryAction, openDownloadPage } = useUpdateActions();

  const runCheck = useCallback(
    async (manual: boolean) => {
      if (!isTauriRuntime) {
        if (manual) {
          showToast(t("update.previewToast"), "info");
        }
        return;
      }
      const result = await checkAppUpdate({ force: manual, silent: false });
      if (manual && result) {
        showToast(
          result.updateAvailable
            ? `${t("update.found")} v${result.latestVersion}`
            : `${t("update.alreadyLatest")} v${result.currentVersion}`,
          result.updateAvailable ? "info" : "success"
        );
      }
    },
    [checkAppUpdate, isTauriRuntime, showToast, t]
  );

  useEffect(() => {
    if (!isTauriRuntime) return;
    void runCheck(false);
  }, [isTauriRuntime, runCheck]);

  const currentVersion = info?.currentVersion ?? __APP_VERSION__;
  const publishedAt = info?.publishedAt ? formatDateTime(info.publishedAt) || null : null;
  const assetSize = formatSize(info?.assetSize);
  const notes = info?.releaseNotes?.trim();

  // 用后端给的结构化标记判断，不再拿中文字面量做哨兵（后端一旦本地化该字段就会静默失效）
  const platformLabel = info?.platformLabelIsCurrent
    ? t("update.currentPlatform")
    : (info?.platformLabel ?? "");
  const strategyHint =
    info?.strategy === "windows_installer"
      ? t("update.hint.windowsInstaller")
      : info?.strategy === "macos_dmg"
        ? t("update.hint.macosDmg")
        : info?.strategy
          ? t("update.hint.manual")
          : "";

  return (
    <div className="surface-card p-5 @lg:col-span-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div>
          <div className="flex items-center gap-2 text-sm font-semibold">
            <Sparkles className="h-4 w-4 text-brand-600 dark:text-brand-400" aria-hidden="true" />
            {t("update.cardTitle")}
          </div>
          <p className="mt-1 text-xs text-zinc-600 dark:text-zinc-400">
            {t("update.currentVersion")} <span className="font-mono">v{currentVersion}</span>
            {info && !info.updateAvailable ? ` · ${t("update.alreadyLatest")}` : ""}
            {info?.updateAvailable ? (
              <>
                {" "}
                · {t("update.latestVersion")}{" "}
                <span className="font-mono text-emerald-600 dark:text-emerald-400">
                  v{info.latestVersion}
                </span>
              </>
            ) : null}
          </p>
        </div>
        <button
          type="button"
          disabled={checking || installing}
          onClick={() => void runCheck(true)}
          className="group btn btn-sm btn-secondary shrink-0 gap-1"
        >
          {checking ? (
            <Loader2 className="h-3 w-3 shrink-0 animate-spin" aria-hidden="true" />
          ) : (
            <RefreshCw
              className="h-3 w-3 shrink-0 transition-transform duration-200 group-hover:rotate-[24deg]"
              aria-hidden="true"
            />
          )}
          {checking ? t("update.checking") : t("update.check")}
        </button>
      </div>

      {!isTauriRuntime && !isDemoUpdateEnabled() && (
        <p className="mt-3 rounded-xl bg-zinc-50 p-3 text-xs text-zinc-600 dark:bg-zinc-800/60 dark:text-zinc-300">
          {t("update.previewNotice")}
        </p>
      )}

      {error && (
        <div
          role="alert"
          className="mt-3 flex items-start gap-2 rounded-xl border border-rose-500/20 tone-danger p-3 text-xs"
        >
          <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          <div className="min-w-0">
            <div className="font-medium">{t("update.checkFailed")}</div>
            <div className="mt-0.5 break-all leading-relaxed">{error}</div>
          </div>
        </div>
      )}

      {info?.updateAvailable && (
        <div className="modal-section mt-4 space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-2 text-label-xs text-zinc-500 dark:text-zinc-400">
              <span className="badge badge-brand font-mono font-semibold">
                v{info.latestVersion}
              </span>
              <span className="badge badge-neutral">{platformLabel}</span>
              {info.assetName && (
                <span className="truncate font-mono" title={info.assetName}>
                  {info.assetName}
                </span>
              )}
              {assetSize && <span className="tabular-nums">{assetSize}</span>}
            </div>
            {publishedAt && (
              <span className="text-label-xs text-zinc-400 dark:text-zinc-500">
                {t("update.publishedAt", { time: publishedAt })}
              </span>
            )}
          </div>

          {notes && (
            <div className="max-h-40 overflow-auto whitespace-pre-wrap rounded-xl border border-zinc-200/70 bg-white px-3.5 py-2.5 text-xs leading-relaxed text-zinc-600 dark:border-white/[0.06] dark:bg-[var(--surface-card)] dark:text-zinc-300">
              {notes}
            </div>
          )}

          <div className="flex flex-wrap items-center gap-2">
            {info.strategy === "windows_installer" ? (
              info.assetUrl && info.checksumsUrl ? (
                <button
                  type="button"
                  disabled={installing}
                  onClick={() => void runPrimaryAction()}
                  className="btn btn-md btn-primary shrink-0 gap-1.5"
                >
                  {installing ? (
                    <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" aria-hidden="true" />
                  ) : (
                    <Download className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  )}
                  {installing
                    ? t("update.downloading")
                    : t("update.downloadAndInstall", { version: info.latestVersion })}
                </button>
              ) : (
                <span className="inline-flex items-center rounded-lg border border-amber-500/25 bg-amber-500/10 px-2.5 py-1.5 text-xs text-amber-800 dark:text-amber-300">
                  {t("update.noChecksums")}
                </span>
              )
            ) : (
              <button
                type="button"
                disabled={!info.assetUrl}
                title={!info.assetUrl ? t("update.noMatchedAsset") : undefined}
                onClick={() => void openDownloadPage(info.assetUrl)}
                className="btn btn-md btn-primary shrink-0 gap-1.5"
              >
                <Download className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                {t("update.downloadInstaller", { platform: platformLabel })}
              </button>
            )}
            <button
              type="button"
              onClick={() => void openDownloadPage(info.releaseUrl)}
              className="btn btn-md btn-secondary shrink-0 gap-1"
            >
              <ArrowUpRight className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              {t("update.viewRelease")}
            </button>
          </div>

          <p className="rounded-xl border border-zinc-200/70 bg-white/70 px-3 py-2 text-xs leading-relaxed text-zinc-600 dark:border-white/[0.06] dark:bg-white/[0.02] dark:text-zinc-300">
            {strategyHint || localizeBackendError(info.hint)}
          </p>

          {info.strategy === "macos_dmg" && (
            <ol className="list-decimal space-y-1 pl-5 text-xs leading-relaxed text-zinc-600 dark:text-zinc-400">
              <li>{t("update.macStep1")}</li>
              <li>{t("update.macStep2")}</li>
              <li>
                {t("update.macStep3Prefix")}{" "}
                <code className="rounded bg-zinc-100 px-1 py-0.5 font-mono dark:bg-zinc-800">
                  xattr -cr /Applications/Qwitch.app
                </code>
                {t("update.macStep3Suffix")}
              </li>
            </ol>
          )}
        </div>
      )}

      {info && !info.updateAvailable && !error && (
        <div className="mt-3 flex items-center gap-2 rounded-xl border border-emerald-500/20 tone-success p-3 text-xs">
          <CheckCircle2 className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          {t("update.upToDateBox")}
        </div>
      )}
    </div>
  );
}
