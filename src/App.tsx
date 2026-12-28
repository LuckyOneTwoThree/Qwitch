import { Suspense, lazy, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { emit } from "@tauri-apps/api/event";
import { Monitor, PanelTop, Moon, Sun, Activity } from "lucide-react";
import { QwitchProvider, useQwitch, useToastActions } from "./context/QwitchContext";
import { PoolPrototypeProvider } from "./context/usePoolPrototypeStore";
import { ToastViewport } from "./components/ui/ToastViewport";
import { listen } from "@tauri-apps/api/event";
import { normalizeLocalePreference, setGlobalLocale, useI18n } from "./i18n";
import { loadPluginCatalog, reloadPluginCatalog } from "./domain/pluginCatalog";
import type { AppSettings } from "./types/qwitch";
import type { TrayNavigateTarget } from "./types/pool";
import type { CapsuleMode } from "./components/cockpit/cockpitApi";

// Dashboard 只在主窗口 / 预览模式用到，TrayPopover 只在托盘窗口 / 预览切到托盘时用到，
// CapsuleWindow 只在独立悬浮胶囊窗口 / 预览切到胶囊时用到。
const Dashboard = lazy(() =>
  import("./pages/Dashboard").then((m) => ({ default: m.Dashboard }))
);
const TrayPopover = lazy(() =>
  import("./pages/TrayPopover").then((m) => ({ default: m.TrayPopover }))
);
const CapsuleWindow = lazy(() =>
  import("./pages/CapsuleWindow").then((m) => ({ default: m.CapsuleWindow }))
);

function applyDocumentTheme(themePref: string | undefined) {
  const prefersDark =
    typeof window !== "undefined" &&
    window.matchMedia?.("(prefers-color-scheme: dark)").matches;
  const isDark = themePref === "dark" || (themePref !== "light" && prefersDark);
  document.documentElement.classList.toggle("dark", isDark);
}

/**
 * 隔离的悬浮胶囊入口：绕开 QwitchProvider 与 AppPoolBridge，
 * 仅加载主题/语言设置与胶囊驾驶舱自身订阅。
 */
function CapsuleAppRoot() {
  const [excludeCapture, setExcludeCapture] = useState(false);
  const [pinned, setPinned] = useState(false);
  const searchParams =
    typeof window !== "undefined" ? new URLSearchParams(window.location.search) : null;
  const rawMode = searchParams?.get("mode") ?? null;
  const rawRole = searchParams?.get("role") ?? null;
  const rawSide = searchParams?.get("side") ?? null;
  const nativeAnim = searchParams?.get("nativeAnim") === "1";
  const windowRole =
    rawRole === "handle" || rawRole === "drawer" ? rawRole : "combined";
  const initialMode: CapsuleMode =
    windowRole === "drawer"
      ? "expanded"
      : rawMode === "docked_left" || rawMode === "docked_right" || rawMode === "expanded"
        ? rawMode
        : "docked_right";
  const initialDockSide: "left" | "right" =
    rawSide === "left" || rawMode === "docked_left" ? "left" : "right";

  useEffect(() => {
    document.documentElement.classList.add("capsule-window");
    const isTauri = "__TAURI_INTERNALS__" in window;
    let disposed = false;
    let themePref: string | undefined;
    applyDocumentTheme(themePref);

    const syncSettings = (settings: Partial<AppSettings>) => {
      themePref = settings.theme;
      applyDocumentTheme(themePref);
      setGlobalLocale(normalizeLocalePreference(settings.locale), false);
      setExcludeCapture(Boolean(settings.capsuleExcludeFromCapture));
      setPinned(Boolean(settings.capsulePinned));
    };

    const media =
      typeof window !== "undefined" && typeof window.matchMedia === "function"
        ? window.matchMedia("(prefers-color-scheme: dark)")
        : null;
    const onSystemThemeChange = () => applyDocumentTheme(themePref);
    media?.addEventListener?.("change", onSystemThemeChange);

    if (isTauri) {
      void loadPluginCatalog();
      void invoke<AppSettings>("get_app_settings")
        .then((s) => {
          if (!disposed) syncSettings(s);
        })
        .catch(() => {});
    }

    let unlisten: (() => void) | undefined;
    let unlistenPlugins: (() => void) | undefined;
    if (isTauri) {
      void listen<AppSettings>("qwitch://settings-updated", (event) => {
        if (!disposed) syncSettings(event.payload);
      }).then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      });
      void listen("qwitch://plugins-updated", () => {
        if (!disposed) void reloadPluginCatalog();
      }).then((fn) => {
        if (disposed) fn();
        else unlistenPlugins = fn;
      });
    }

    return () => {
      disposed = true;
      media?.removeEventListener?.("change", onSystemThemeChange);
      unlisten?.();
      unlistenPlugins?.();
      document.documentElement.classList.remove("capsule-window");
    };
  }, []);

  return (
    <Suspense fallback={null}>
      <CapsuleWindow
        initialMode={initialMode}
        windowRole={windowRole}
        initialDockSide={initialDockSide}
        initialExcludeCapture={excludeCapture}
        initialPinned={pinned}
        nativeAnim={nativeAnim}
      />
    </Suspense>
  );
}

function PrototypeShell() {
  const params = new URLSearchParams(window.location.search);
  const isTauriTrayWindow = params.get("view") === "tray";
  const isTauriRuntime = "__TAURI_INTERNALS__" in window;

  const [previewMode, setPreviewMode] = useState<"dashboard" | "tray" | "capsule">("dashboard");
  const [previewCapsuleMode, setPreviewCapsuleMode] = useState<CapsuleMode>("docked_right");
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
              <button
                type="button"
                aria-pressed={previewMode === "capsule"}
                onClick={() => setPreviewMode("capsule")}
                className={`inline-flex items-center gap-1 rounded-md px-2.5 py-1 text-label-xs font-medium transition ${
                  previewMode === "capsule"
                    ? "bg-white text-zinc-900 shadow-card dark:bg-zinc-700 dark:text-zinc-100"
                    : "text-zinc-500 transition hover:text-zinc-800 dark:text-zinc-400 dark:hover:text-zinc-100"
                }`}
              >
                <Activity className="h-3 w-3" aria-hidden="true" />
                {t("app.previewCapsule")}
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
      ) : previewMode === "tray" ? (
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
      ) : (
        <div className="flex min-h-0 flex-1 items-center justify-center overflow-y-auto bg-zinc-100 p-8 dark:bg-zinc-950">
          <div
            className={
              previewCapsuleMode === "expanded"
                ? "h-[480px] w-[352px]"
                : "h-[88px] w-[28px]"
            }
          >
            <Suspense fallback={<div className="h-full w-full" aria-busy="true" />}>
              <CapsuleWindow
                previewMode
                initialMode={previewCapsuleMode}
                onModeChange={setPreviewCapsuleMode}
                onOpenMainPreview={(target) => {
                  if (target) setPreviewNavTarget({ ...target } as TrayNavigateTarget);
                  setPreviewMode("dashboard");
                }}
              />
            </Suspense>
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
  const isCapsuleWindow =
    typeof window !== "undefined" &&
    new URLSearchParams(window.location.search).get("view") === "capsule";
  if (isCapsuleWindow) {
    return <CapsuleAppRoot />;
  }
  return (
    <QwitchProvider>
      <AppPoolBridge>
        <PrototypeShell />
      </AppPoolBridge>
    </QwitchProvider>
  );
}
