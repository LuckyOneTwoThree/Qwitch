import { Suspense, lazy, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { emit } from "@tauri-apps/api/event";
import { Monitor, PanelTop, Moon, Sun } from "lucide-react";
import { QwitchProvider, useQwitch, useToastActions } from "./context/QwitchContext";
import { PoolPrototypeProvider } from "./context/usePoolPrototypeStore";
import { ToastViewport } from "./components/ui/ToastViewport";
import { useI18n } from "./i18n";
import type { TrayNavigateTarget } from "./types/pool";

// Dashboard 只在主窗口 / 预览模式用到，TrayPopover 只在托盘窗口 / 预览切到托盘时用到：
// 按需加载避免互相解析对方整套依赖。
const Dashboard = lazy(() =>
  import("./pages/Dashboard").then((m) => ({ default: m.Dashboard }))
);
const TrayPopover = lazy(() =>
  import("./pages/TrayPopover").then((m) => ({ default: m.TrayPopover }))
);

function PrototypeShell() {
  const params = new URLSearchParams(window.location.search);
  const isTauriTrayWindow = params.get("view") === "tray";
  const isTauriRuntime = "__TAURI_INTERNALS__" in window;

  const [previewMode, setPreviewMode] = useState<"dashboard" | "tray">("dashboard");
  const [previewNavTarget, setPreviewNavTarget] = useState<TrayNavigateTarget | null>(null);
  const { theme, toggleTheme } = useQwitch();
  const { t } = useI18n();

  useEffect(() => {
    document.documentElement.classList.toggle("tray-window", isTauriTrayWindow);
    return () => {
      document.documentElement.classList.remove("tray-window");
    };
  }, [isTauriTrayWindow]);

  if (isTauriTrayWindow) {
    return (
      <div className="relative h-screen w-screen bg-transparent p-2 pt-1 pb-2.5">
        <Suspense fallback={null}>
          <TrayPopover
            onOpenMain={(target) => {
              void (async () => {
                try {
                  await invoke("show_main_window");
                  if (target?.nav || target?.agentId) {
                    await emit("qwitch://navigate", target);
                  }
                } catch (err) {
                  console.error("[Qwitch] Failed to open main window from tray:", err);
                }
              })();
            }}
          />
        </Suspense>
        <ToastViewport compact />
      </div>
    );
  }

  return (
    <div className="relative flex h-screen flex-col overflow-hidden">
      {!isTauriRuntime && (
        <div className="z-40 flex shrink-0 items-center justify-between border-b border-zinc-200 bg-zinc-100 px-4 py-1.5 text-xs dark:border-zinc-800 dark:bg-zinc-900">
          <span className="font-medium text-zinc-500 dark:text-zinc-400">
            {t("app.previewBanner")}
          </span>
          <div className="flex items-center gap-2">
            <div role="group" aria-label={t("app.previewGroupAria")} className="inline-flex rounded-lg bg-zinc-200/70 p-0.5 dark:bg-zinc-800">
              <button
                type="button"
                aria-pressed={previewMode === "dashboard"}
                onClick={() => setPreviewMode("dashboard")}
                className={`inline-flex items-center gap-1 rounded-md px-2.5 py-1 text-label-xs font-medium transition ${
                  previewMode === "dashboard"
                    ? "bg-white text-zinc-900 shadow-card dark:bg-zinc-700 dark:text-zinc-100"
                    : "text-zinc-500 transition hover:text-zinc-800 dark:text-zinc-400 dark:hover:text-zinc-100"
                }`}
              >
                <Monitor className="h-3 w-3" aria-hidden="true" />
                {t("app.previewDashboard")}
              </button>
              <button
                type="button"
                aria-pressed={previewMode === "tray"}
                onClick={() => setPreviewMode("tray")}
                className={`inline-flex items-center gap-1 rounded-md px-2.5 py-1 text-label-xs font-medium transition ${
                  previewMode === "tray"
                    ? "bg-white text-zinc-900 shadow-card dark:bg-zinc-700 dark:text-zinc-100"
                    : "text-zinc-500 transition hover:text-zinc-800 dark:text-zinc-400 dark:hover:text-zinc-100"
                }`}
              >
                <PanelTop className="h-3 w-3" aria-hidden="true" />
                {t("app.previewTray")}
              </button>
            </div>
            <button
              type="button"
              onClick={toggleTheme}
              title={t("common.toggleTheme")}
              aria-label={t("common.toggleThemeAria")}
              className="btn btn-icon btn-secondary"
            >
              {theme === "dark" ? (
                <Sun className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <Moon className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </button>
          </div>
        </div>
      )}

      {previewMode === "dashboard" ? (
        <>
          <div className="min-h-0 flex-1 overflow-hidden">
            <Suspense fallback={<div className="h-full w-full" aria-busy="true" />}>
              <Dashboard externalNavTarget={previewNavTarget} />
            </Suspense>
          </div>
          <ToastViewport />
        </>
      ) : (
        <div className="flex min-h-0 flex-1 items-center justify-center overflow-y-auto bg-zinc-100 p-8 dark:bg-zinc-950">
          <div className="relative h-[500px] w-[384px] p-2 pt-1 pb-2.5">
            <Suspense fallback={<div className="h-full w-full" aria-busy="true" />}>
              <TrayPopover
                onOpenMain={(target) => {
                  if (target) setPreviewNavTarget({ ...target });
                  setPreviewMode("dashboard");
                }}
              />
            </Suspense>
            <ToastViewport compact contained />
          </div>
        </div>
      )}
    </div>
  );
}

function AppPoolBridge({ children }: { children: React.ReactNode }) {
  const { showToast } = useToastActions();
  return <PoolPrototypeProvider onToast={showToast}>{children}</PoolPrototypeProvider>;
}

export default function App() {
  return (
    <QwitchProvider>
      <AppPoolBridge>
        <PrototypeShell />
      </AppPoolBridge>
    </QwitchProvider>
  );
}
