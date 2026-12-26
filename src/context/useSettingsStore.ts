import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { resolveTheme } from "./logStateUtils";
import {
  buildSettingsSavePayload,
  normalizeAppSettings,
  sanitizeAppSettingsPatch,
} from "./settingsUtils";
import { LOCALE_STORAGE_KEY, normalizeLocalePreference, setGlobalLocale, t } from "../i18n";
import { localizeBackendError } from "../i18n/backendErrors";
import type { AppSettings } from "../types/qwitch";

const getInitialTheme = (): "light" | "dark" => {
  if (typeof window === "undefined") return "light";
  try {
    const saved = window.localStorage.getItem("qwitch.theme");
    if (saved === "dark" || saved === "light") return saved;
    if (window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches) {
      return "dark";
    }
  } catch {
    // ignore storage access errors
  }
  return "light";
};

const syncThemeStorage = (nextTheme: "light" | "dark" | "system") => {
  try {
    window.localStorage.setItem("qwitch.theme", nextTheme);
  } catch {
    // ignore
  }
};

function normalizeClientPathClient(raw: string): string {
  const stripNoise = (s: string) =>
    s.replace(
      /^[\s\uFEFF\u200B-\u200F\u202A-\u202E\u2066-\u2069]+|[\s\uFEFF\u200B-\u200F\u202A-\u202E\u2066-\u2069]+$/g,
      ""
    );
  const trimmed = stripNoise(raw);
  if (
    trimmed.length >= 2 &&
    ((trimmed.startsWith('"') && trimmed.endsWith('"')) ||
      (trimmed.startsWith("'") && trimmed.endsWith("'")))
  ) {
    return stripNoise(trimmed.slice(1, -1));
  }
  return trimmed;
}

interface UseSettingsStoreArgs {
  isTauriRuntime: boolean;
  showToast: (message: string, tone?: "success" | "error" | "warning" | "info") => void;
  /** 关闭自动领取时同步清除主流程的待领取标记（跨 store 副作用） */
  pendingAutoClaimRef: React.MutableRefObject<boolean>;
}

/**
 * Settings 域 store：应用设置、主题、抖动区间、日志保留、自定义客户端路径，
 * 以及保存串行链/脏标记保护逻辑。四 store 拆分之一。
 */
export function useSettingsStore({
  isTauriRuntime,
  showToast,
  pendingAutoClaimRef,
}: UseSettingsStoreArgs) {
  const [appSettings, setAppSettings] = useState<AppSettings>(() => normalizeAppSettings());
  const [theme, setTheme] = useState<"light" | "dark">(getInitialTheme);
  const [jitterRangeMs, setJitterRangeMsState] = useState<[number, number]>([1500, 3500]);
  const [logRetention, setLogRetentionState] = useState<{
    archiveAfterDays: number;
    maxActiveCount: number;
  }>({ archiveAfterDays: 14, maxActiveCount: 200 });
  const [customClientPaths, setCustomClientPaths] = useState<Record<string, string>>({});

  const appSettingsRef = useRef(appSettings);
  appSettingsRef.current = appSettings;
  /** 是否已从磁盘成功载入过一次设置；未载入前不得以默认值作为保存基线。 */
  const settingsHydratedRef = useRef(false);
  const jitterDirtyRef = useRef(false);
  const logRetentionDirtyRef = useRef(false);
  const settingsSaveChainRef = useRef<Promise<boolean>>(Promise.resolve(true));

  const setJitterRangeMs = useCallback((range: [number, number]) => {
    jitterDirtyRef.current = true;
    setJitterRangeMsState(range);
  }, []);

  const setLogRetention = useCallback(
    (next: { archiveAfterDays: number; maxActiveCount: number }) => {
      logRetentionDirtyRef.current = true;
      setLogRetentionState(next);
    },
    []
  );

  const resetSettingsDrafts = useCallback(() => {
    jitterDirtyRef.current = false;
    logRetentionDirtyRef.current = false;
    const persisted = appSettingsRef.current;
    setJitterRangeMsState([persisted.jitterMinMs, persisted.jitterMaxMs]);
    setLogRetentionState({
      archiveAfterDays: persisted.logArchiveAfterDays ?? 14,
      maxActiveCount: persisted.logMaxActiveCount ?? 200,
    });
  }, []);

  const applyIncomingSettings = useCallback(
    (raw?: Partial<AppSettings> | null, forceDrafts = false) => {
      const normalized = normalizeAppSettings(raw, appSettingsRef.current);
      settingsHydratedRef.current = true;
      setAppSettings(normalized);
      appSettingsRef.current = normalized;
      if (!normalized.autoClaimDaily) {
        pendingAutoClaimRef.current = false;
      }
      setTheme(resolveTheme(normalized.theme));
      syncThemeStorage(normalized.theme);
      // 后台同步/回读只更新内存态，不覆盖 localStorage 中的用户语言偏好。
      setGlobalLocale(normalizeLocalePreference(normalized.locale), false);
      setCustomClientPaths(normalized.customClientPaths);
      if (forceDrafts || !jitterDirtyRef.current) {
        setJitterRangeMsState([normalized.jitterMinMs, normalized.jitterMaxMs]);
      }
      if (forceDrafts || !logRetentionDirtyRef.current) {
        setLogRetentionState({
          archiveAfterDays: normalized.logArchiveAfterDays ?? 14,
          maxActiveCount: normalized.logMaxActiveCount ?? 200,
        });
      }
    },
    [pendingAutoClaimRef]
  );

  useEffect(() => {
    document.documentElement.classList.toggle("dark", theme === "dark");
  }, [theme]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const onStorage = (e: StorageEvent) => {
      if (e.key === LOCALE_STORAGE_KEY && e.newValue) {
        const nextLocale = normalizeLocalePreference(e.newValue);
        setGlobalLocale(nextLocale, false);
      }
    };
    window.addEventListener("storage", onStorage);
    return () => window.removeEventListener("storage", onStorage);
  }, []);

  // system 主题运行时跟随系统深浅色切换（兼容旧版 WKWebView addListener）
  useEffect(() => {
    if (appSettings.theme !== "system" || typeof window === "undefined" || !window.matchMedia) {
      return;
    }
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const onChange = () => setTheme(mq.matches ? "dark" : "light");
    if (typeof mq.addEventListener === "function") {
      mq.addEventListener("change", onChange);
      return () => mq.removeEventListener("change", onChange);
    }
    if (typeof mq.addListener === "function") {
      mq.addListener(onChange);
      return () => mq.removeListener(onChange);
    }
  }, [appSettings.theme]);

  const saveAppSettings = useCallback(
    (next: Partial<AppSettings>, silent = false): Promise<boolean> => {
      const run = settingsSaveChainRef.current
        .catch(() => false)
        .then(async () => {
          // 首载尚未完成（或首载失败）时，local state 仍是默认值；若直接以它为基线
          // 构建整份 payload，会把磁盘上的信任列表、自定义路径、自动化配置一并清空。
          // 这里先回读磁盘设置作为合并基线，读不到就拒绝本次保存。
          if (isTauriRuntime && !settingsHydratedRef.current) {
            try {
              const fresh = await invoke<AppSettings>("get_app_settings");
              // 回读磁盘设置只补全合并基线，不得覆盖用户尚未保存的抖动/日志保留草稿。
              applyIncomingSettings(fresh);
            } catch (err) {
              showToast(
                t("toast.settingsSaveFailed", {
                  err: localizeBackendError(String(err)),
                }),
                "error"
              );
              return false;
            }
          }
          const previous = appSettingsRef.current;
          const sanitizedNext = sanitizeAppSettingsPatch(next);
          const touchesJitter =
            next.jitterMinMs !== undefined || next.jitterMaxMs !== undefined;
          const touchesRetention =
            next.logArchiveAfterDays !== undefined ||
            next.logMaxActiveCount !== undefined;
          const payload = buildSettingsSavePayload(sanitizedNext, previous);

          if (touchesJitter) {
            payload.jitterMinMs = Math.max(500, payload.jitterMinMs);
            payload.jitterMaxMs = Math.max(payload.jitterMinMs, payload.jitterMaxMs);
          }

          if (sanitizedNext.autoClaimDaily === false) {
            pendingAutoClaimRef.current = false;
          }

          if (isTauriRuntime) {
            // 外部插件信任/重签必须经后端原生对话框确认：
            // 对「本次新增信任」或「内容哈希发生变化（重签）」的插件逐个索取一次性票据。
            // 弹窗确认放在前端乐观更新之前：用户一旦取消，前端状态完全未脏化，
            // 不会导致后续保存设置永久失败。
            const trustedAdapterTickets: Record<string, string> = {};
            const pluginsNeedingTicket = (payload.trustedAdapters ?? []).filter((id) => {
              const prevTrusted = (previous.trustedAdapters ?? []).includes(id);
              if (!prevTrusted) return true;
              const nextHash = payload.trustedAdapterHashes?.[id]?.trim();
              const prevHash = previous.trustedAdapterHashes?.[id]?.trim();
              if (!nextHash) return false;
              return !prevHash || prevHash.toLowerCase() !== nextHash.toLowerCase();
            });
            for (const id of pluginsNeedingTicket) {
              try {
                trustedAdapterTickets[id] = await invoke<string>(
                  "request_plugin_trust",
                  { adapterId: id }
                );
              } catch (err) {
                showToast(t("toast.pluginTrustDenied", { id, err: localizeBackendError(String(err)) }), "warning");
                return false;
              }
            }

            // 自定义客户端路径信任：不在默认安装位置内的新增/变更路径必须先经
            // 后端原生对话框确认并取得一次性票据（白名单内的路径后端直接返回空串）。
            // 若本次显式保存了 customClientPaths 且路径文本未变，也一并做校验以便在
            // 客户端更新导致指纹变化或旧版升级缺失指纹时可点击「保存路径」重签恢复。
            const trustedClientPathTickets: Record<string, string> = {};
            const prevPaths = previous.customClientPaths ?? {};
            const clientPathKeys = Object.keys(payload.customClientPaths ?? {});
            const changedClientPathTools = clientPathKeys.filter((tool) => {
              const nextPath = normalizeClientPathClient(payload.customClientPaths[tool] ?? "");
              const prevPath = normalizeClientPathClient(prevPaths[tool] ?? "");
              return nextPath !== "" && nextPath !== prevPath;
            });
            const toolsToVerify =
              "customClientPaths" in next && changedClientPathTools.length === 0
                ? clientPathKeys.filter(
                    (tool) =>
                      normalizeClientPathClient(payload.customClientPaths[tool] ?? "") !== ""
                  )
                : changedClientPathTools;
            for (const tool of toolsToVerify) {
              try {
                const ticket = await invoke<string>("request_client_path_trust", {
                  toolId: tool,
                  path: payload.customClientPaths[tool] ?? "",
                });
                if (ticket) trustedClientPathTickets[tool] = ticket;
              } catch (err) {
                showToast(
                  t("toast.clientPathTrustDenied", {
                    tool,
                    err: localizeBackendError(String(err)),
                  }),
                  "warning"
                );
                return false;
              }
            }

            setAppSettings(payload);
            appSettingsRef.current = payload;
            setTheme(resolveTheme(payload.theme));
            syncThemeStorage(payload.theme);
            setGlobalLocale(normalizeLocalePreference(payload.locale));
            setCustomClientPaths(payload.customClientPaths);
            if (touchesJitter) {
              setJitterRangeMsState([payload.jitterMinMs, payload.jitterMaxMs]);
            }
            if (touchesRetention) {
              setLogRetentionState({
                archiveAfterDays: payload.logArchiveAfterDays ?? 14,
                maxActiveCount: payload.logMaxActiveCount ?? 200,
              });
            }

            try {
              const saved = await invoke<AppSettings>("save_app_settings", {
                settings: payload,
                trustedAdapterTickets,
                trustedClientPathTickets,
              });
              if (touchesJitter) jitterDirtyRef.current = false;
              if (touchesRetention) logRetentionDirtyRef.current = false;
              applyIncomingSettings(saved);
              if (!silent) showToast(t("toast.settingsSaved"), "success");
              return true;
            } catch (err) {
              // 回滚只恢复已保存字段，保留未保存的抖动/日志保留草稿
              setAppSettings(previous);
              appSettingsRef.current = previous;
              setTheme(resolveTheme(previous.theme));
              syncThemeStorage(previous.theme);
              setGlobalLocale(normalizeLocalePreference(previous.locale));
              setCustomClientPaths(previous.customClientPaths);
              showToast(t("toast.settingsSaveFailed", { err: localizeBackendError(String(err)) }), "error");
              return false;
            }
          } else {
            setAppSettings(payload);
            appSettingsRef.current = payload;
            setTheme(resolveTheme(payload.theme));
            syncThemeStorage(payload.theme);
            setGlobalLocale(normalizeLocalePreference(payload.locale));
            setCustomClientPaths(payload.customClientPaths);
            if (touchesJitter) {
              setJitterRangeMsState([payload.jitterMinMs, payload.jitterMaxMs]);
            }
            if (touchesRetention) {
              setLogRetentionState({
                archiveAfterDays: payload.logArchiveAfterDays ?? 14,
                maxActiveCount: payload.logMaxActiveCount ?? 200,
              });
            }
            if (touchesJitter) jitterDirtyRef.current = false;
            if (touchesRetention) logRetentionDirtyRef.current = false;
            applyIncomingSettings(payload);
            if (!silent) showToast(t("toast.settingsSaved"), "success");
            return true;
          }
        });
      settingsSaveChainRef.current = run;
      return run;
    },
    [applyIncomingSettings, isTauriRuntime, pendingAutoClaimRef, showToast]
  );

  const toggleTheme = useCallback(() => {
    const nextTheme: "light" | "dark" = theme === "dark" ? "light" : "dark";
    void saveAppSettings({ theme: nextTheme }, true);
  }, [saveAppSettings, theme]);

  return {
    appSettings,
    appSettingsRef,
    theme,
    jitterRangeMs,
    logRetention,
    customClientPaths,
    setJitterRangeMs,
    setLogRetention,
    resetSettingsDrafts,
    applyIncomingSettings,
    saveAppSettings,
    toggleTheme,
  };
}
