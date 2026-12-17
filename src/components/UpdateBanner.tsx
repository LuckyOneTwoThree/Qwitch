import { useState } from "react";
import { ArrowUpRight, Download, Loader2, Sparkles, X } from "lucide-react";
import { useFeedback, useQwitch } from "../context/QwitchContext";
import { isDemoUpdateEnabled } from "../context/useAppUpdate";
import { useUpdateActions } from "../context/useUpdateActions";
import { useI18n } from "../i18n";

/**
 * 主窗口顶部的「有新版本」提示条。
 *
 * 背景：更新入口此前只存在于设置页最底部（`SettingsView` 中的 `UpdateCard`），
 * 用户在日常使用路径（账号池 / 托盘）完全看不到更新提示。本组件把「发现新版本」
 * 这一状态提升到主窗口常驻可见的位置，点击后直接跳转设置页查看详情。
 *
 * 设计取舍：
 * - 仅在**确实有新版本**时渲染，避免常驻占位；
 * - 允许用户关闭（本次会话内不再提示），关闭状态不持久化——
 *   下次启动仍会提示，避免用户永久错过安全更新；
 * - 主按钮区分平台：Windows 可直接应用内安装，macOS 走浏览器下载页。
 */
export function UpdateBanner({
  onOpenSettings,
  dismissed: controlledDismissed,
  onDismiss,
}: {
  onOpenSettings: () => void;
  dismissed?: boolean;
  onDismiss?: () => void;
}) {
  const { isTauriRuntime } = useQwitch();
  const { updateInfo: info } = useFeedback();
  const { t } = useI18n();
  const [localDismissed, setLocalDismissed] = useState(false);
  const dismissed = controlledDismissed ?? localDismissed;
  const handleDismiss = onDismiss ?? (() => setLocalDismissed(true));
  const {
    installing,
    runPrimaryAction,
    primaryLabel,
  } = useUpdateActions();

  // 仅在有新版本时出现；浏览器预览模式除非显式传入 ?demoUpdate=1 否则不提示
  if ((!isTauriRuntime && !isDemoUpdateEnabled()) || !info?.updateAvailable || dismissed) {
    return null;
  }

  const canAutoInstall = info.canAutoInstall && Boolean(info.assetUrl);

  return (
    <div
      role="status"
      className="surface-card qwt-rail-active flex flex-wrap items-center justify-between gap-3 px-3.5 py-2.5 text-xs"
    >
      <div className="flex min-w-0 flex-1 items-center gap-2.5">
        <span
          aria-hidden="true"
          className="qwt-cut-tr tone-brand flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--radius-inner)]"
          style={{ "--qwt-cut": "6px" } as React.CSSProperties}
        >
          <Sparkles className="h-3.5 w-3.5" />
        </span>
        <span className="flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-0.5 leading-snug text-zinc-800 dark:text-zinc-100">
          <span className="font-medium">{t("update.found")}</span>
          <span className="badge badge-brand font-mono font-semibold">v{info.latestVersion}</span>
          <span className="text-label-xs text-zinc-500 dark:text-zinc-400">
            · {t("update.current")} v{info.currentVersion}
          </span>
        </span>
      </div>

      <div className="flex shrink-0 items-center gap-1.5">
        <button
          type="button"
          onClick={onOpenSettings}
          className="btn btn-xs btn-ghost shrink-0 gap-1 whitespace-nowrap text-zinc-600 hover:text-zinc-900 dark:text-zinc-300 dark:hover:text-zinc-100"
        >
          {t("update.details")}
          <ArrowUpRight className="h-3 w-3 shrink-0" aria-hidden="true" />
        </button>

        <button
          type="button"
          disabled={installing}
          onClick={() => void runPrimaryAction()}
          title={primaryLabel}
          aria-label={primaryLabel}
          className="btn btn-xs btn-primary shrink-0 gap-1 whitespace-nowrap"
        >
          {installing ? (
            <Loader2 className="h-3 w-3 shrink-0 animate-spin" aria-hidden="true" />
          ) : (
            <Download className="h-3 w-3 shrink-0" aria-hidden="true" />
          )}
          {installing
            ? t("update.installing")
            : canAutoInstall
              ? t("update.installNow")
              : t("update.download")}
        </button>

        <button
          type="button"
          onClick={handleDismiss}
          title={t("update.dismissTitle")}
          aria-label={t("update.dismissAria")}
          className="btn btn-icon btn-ghost h-6 w-6 min-h-0 min-w-0 shrink-0 text-zinc-400 hover:text-zinc-700 dark:hover:text-zinc-200"
        >
          <X className="h-3.5 w-3.5" aria-hidden="true" />
        </button>
      </div>
    </div>
  );
}
