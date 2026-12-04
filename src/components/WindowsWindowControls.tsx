import { isTauri } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useState } from "react";
import { useI18n } from "../i18n";

/**
 * Windows 无边框一体化顶栏的右上角窗口控制按钮（最小化 / 最大化还原 / 关闭）。
 * 仅在 Windows 渲染；macOS 继续使用原生 Overlay 红绿灯。
 */
export function WindowsWindowControls() {
  const { t } = useI18n();
  const [isMaximized, setIsMaximized] = useState(false);

  useEffect(() => {
    if (!isTauri()) return;
    let active = true;
    let unlisten: (() => void) | null = null;
    let resizeTimer: number | null = null;
    let inFlight = false;
    let pending = false;

    const syncMaximized = async () => {
      // 查询在途时不能直接丢弃：resize 事件按 120ms 去抖后只剩最后一次，
      // 若它恰好落在上一次查询未完成期间而被丢掉，就不会再有事件来纠正按钮状态。
      // 改为记 pending，结束后补查一次。
      if (inFlight) {
        pending = true;
        return;
      }
      inFlight = true;
      try {
        const maximized = await getCurrentWindow().isMaximized();
        if (active) setIsMaximized(maximized);
      } catch {
        /* ignore */
      } finally {
        inFlight = false;
        if (pending && active) {
          pending = false;
          void syncMaximized();
        }
      }
    };

    void syncMaximized();
    void (async () => {
      try {
        const fn = await getCurrentWindow().onResized(() => {
          if (resizeTimer !== null) window.clearTimeout(resizeTimer);
          resizeTimer = window.setTimeout(() => {
            resizeTimer = null;
            void syncMaximized();
          }, 120);
        });
        if (active) {
          unlisten = fn;
        } else {
          fn();
        }
      } catch {
        /* ignore */
      }
    })();

    return () => {
      active = false;
      if (resizeTimer !== null) window.clearTimeout(resizeTimer);
      if (unlisten) unlisten();
    };
  }, []);

  const handleMinimize = () => {
    if (!isTauri()) return;
    void getCurrentWindow().minimize().catch(() => {});
  };

  const handleToggleMaximize = () => {
    if (!isTauri()) return;
    void (async () => {
      try {
        const win = getCurrentWindow();
        await win.toggleMaximize();
        setIsMaximized(await win.isMaximized());
      } catch {
        /* ignore */
      }
    })();
  };

  const handleClose = () => {
    if (!isTauri()) return;
    void getCurrentWindow().close().catch(() => {});
  };

  return (
    <div className="ml-0 flex shrink-0 items-center gap-0.5 pl-1.5">
      <span
        aria-hidden="true"
        className="mr-1.5 h-4 w-px bg-zinc-200 dark:bg-zinc-700/80"
      />
      <button
        type="button"
        onClick={handleMinimize}
        title={t("window.minimizeTitle")}
        aria-label={t("window.minimizeAria")}
        className="inline-flex h-7 w-9 items-center justify-center rounded-md text-zinc-600 transition hover:bg-zinc-200/80 hover:text-zinc-900 dark:text-zinc-300 dark:hover:bg-zinc-700/70 dark:hover:text-zinc-100"
      >
        <svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">
          <path d="M1 5h8" stroke="currentColor" strokeWidth="1" strokeLinecap="round" />
        </svg>
      </button>
      <button
        type="button"
        onClick={handleToggleMaximize}
        title={isMaximized ? t("window.restoreTitle") : t("window.maximizeTitle")}
        aria-label={isMaximized ? t("window.restoreAria") : t("window.maximizeAria")}
        className="inline-flex h-7 w-9 items-center justify-center rounded-md text-zinc-600 transition hover:bg-zinc-200/80 hover:text-zinc-900 dark:text-zinc-300 dark:hover:bg-zinc-700/70 dark:hover:text-zinc-100"
      >
        {isMaximized ? (
          <svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">
            <path
              d="M3 2.5h4.5V7M1.5 3.5h5v5h-5z"
              stroke="currentColor"
              strokeWidth="1"
              strokeLinejoin="round"
            />
          </svg>
        ) : (
          <svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">
            <rect
              x="1.5"
              y="1.5"
              width="7"
              height="7"
              stroke="currentColor"
              strokeWidth="1"
              strokeLinejoin="round"
            />
          </svg>
        )}
      </button>
      <button
        type="button"
        onClick={handleClose}
        title={t("window.closeTitle")}
        aria-label={t("window.closeAria")}
        className="inline-flex h-7 w-9 items-center justify-center rounded-md text-zinc-600 transition hover:bg-[#e81123] hover:text-white dark:text-zinc-300 dark:hover:bg-[#e81123] dark:hover:text-white"
      >
        <svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">
          <path
            d="M1.5 1.5l7 7M8.5 1.5l-7 7"
            stroke="currentColor"
            strokeWidth="1"
            strokeLinecap="round"
          />
        </svg>
      </button>
    </div>
  );
}
