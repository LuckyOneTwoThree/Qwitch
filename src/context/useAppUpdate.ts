import { useCallback, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { AppUpdateInfo } from "../types/qwitch";
import { localizeBackendError } from "../i18n/backendErrors";

const UPDATE_CHECK_CACHE_MS = 10 * 60_000;

export function isDemoUpdateEnabled(): boolean {
  if (!import.meta.env.DEV || typeof window === "undefined") return false;
  return new URLSearchParams(window.location.search).get("demoUpdate") === "1";
}

const DEMO_UPDATE_INFO: AppUpdateInfo = {
  updateAvailable: true,
  currentVersion: typeof __APP_VERSION__ !== "undefined" ? __APP_VERSION__ : "0.12.1",
  latestVersion: "0.13.0",
  platformLabel: "macOS (Apple Silicon)",
  platformLabelIsCurrent: false,
  strategy: "macos_dmg",
  canAutoInstall: false,
  assetName: "Qwitch_0.13.0_aarch64.dmg",
  assetUrl: "https://github.com/LuckyOneTwoThree/Qwitch/releases/tag/v0.13.0",
  assetSize: 18_400_000,
  publishedAt: "2026-12-17T08:00:00Z",
  releaseUrl: "https://github.com/LuckyOneTwoThree/Qwitch/releases/tag/v0.13.0",
  releaseNotes:
    "- Unified modal & tray popover surfaces\n- Zero-jank micro-animations for Windows WebView2",
  hint: "",
};

/** 软件更新检查：10 分钟缓存 + 并发合并 + 静默模式。 */
export function useAppUpdate(isTauriRuntime: boolean) {
  const [updateInfo, setUpdateInfo] = useState<AppUpdateInfo | null>(() =>
    isDemoUpdateEnabled() ? DEMO_UPDATE_INFO : null
  );
  const [updateChecking, setUpdateChecking] = useState(false);
  const [updateError, setUpdateError] = useState<string | null>(null);
  const updateInfoRef = useRef<AppUpdateInfo | null>(null);
  updateInfoRef.current = updateInfo;
  const lastUpdateCheckAtRef = useRef(0);
  const updateCheckInFlightRef = useRef<Promise<AppUpdateInfo | null> | null>(null);

  const checkAppUpdate = useCallback(
    async (options?: { force?: boolean; silent?: boolean }): Promise<AppUpdateInfo | null> => {
      if (!isTauriRuntime) return null;
      const force = Boolean(options?.force);
      const silent = Boolean(options?.silent);
      if (
        !force &&
        updateInfoRef.current &&
        Date.now() - lastUpdateCheckAtRef.current < UPDATE_CHECK_CACHE_MS
      ) {
        return updateInfoRef.current;
      }
      if (updateCheckInFlightRef.current) {
        return updateCheckInFlightRef.current;
      }

      setUpdateChecking(true);
      if (!silent) {
        setUpdateError(null);
      }

      const promise = invoke<AppUpdateInfo>("check_app_update")
        .then((info) => {
          updateInfoRef.current = info;
          lastUpdateCheckAtRef.current = Date.now();
          setUpdateInfo(info);
          setUpdateError(null);
          return info;
        })
        .catch((err) => {
          if (!silent) {
            setUpdateError(localizeBackendError(String(err)));
          }
          return null;
        })
        .finally(() => {
          updateCheckInFlightRef.current = null;
          setUpdateChecking(false);
        });

      updateCheckInFlightRef.current = promise;
      return promise;
    },
    [isTauriRuntime]
  );

  return { updateInfo, updateChecking, updateError, checkAppUpdate };
}
