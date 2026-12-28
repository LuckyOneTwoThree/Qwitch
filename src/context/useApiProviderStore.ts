import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  AddApiProviderKeyInput,
  ApiManualModelEntry,
  ApiProviderRecord,
  ApiProviderTestInput,
  ApiProviderTestResult,
  SaveApiProviderInput,
  UpdateApiProviderKeyInput,
} from "../types/apiProvider";
import { buildUpstreamEndpointPreview, maskApiKeyPreview } from "../types/apiProvider";
import { t } from "../i18n";
import { localizeBackendError } from "../i18n/backendErrors";
import { syncApiProviderBrandRegistry } from "../domain/toolRegistry";
import { stabilizeByKey } from "./stableRefs";
import type { AccountSummary, ToastTone } from "../types/qwitch";

const MOCK_INITIAL_PROVIDERS: ApiProviderRecord[] = import.meta.env.DEV
  ? [
      {
        id: "api_deepseek",
        name: "DeepSeek",
        presetId: "deepseek",
        baseUrl: "https://api.deepseek.com",
        wireProtocol: "openai_chat",
        authScheme: "bearer",
        extraHeaders: {},
        manualModels: [
          { id: "deepseek-chat", displayName: "DeepSeek Chat", contextWindow: 64000, maxOutputTokens: 8192 },
          { id: "deepseek-reasoner", displayName: "DeepSeek Reasoner", contextWindow: 64000, maxOutputTokens: 8192 },
        ],
        allowLanHttp: false,
        accentColor: "#4d6bfe",
        enabled: true,
        lastTestStatus: "ok",
        lastTestLatencyMs: 210,
        lastTestedAt: new Date().toISOString(),
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      },
    ]
  : [];

export function useApiProviderStore({
  isTauriRuntime,
  isTrayWindow,
  showToast,
  refreshAccounts,
}: {
  isTauriRuntime: boolean;
  isTrayWindow: boolean;
  showToast: (message: string, tone?: ToastTone) => void;
  refreshAccounts: () => Promise<boolean>;
}) {
  const [apiProviders, setApiProviders] = useState<ApiProviderRecord[]>(() =>
    isTauriRuntime ? [] : MOCK_INITIAL_PROVIDERS
  );
  const requestSeqRef = useRef(0);
  /** 是否成功取到过 API 厂商快照：读取失败时的空列表不能当作「确实没有 API 厂商」 */
  const [hasApiProviderSnapshot, setHasApiProviderSnapshot] = useState<boolean>(!isTauriRuntime);
  const trayDirtyRef = useRef(false);

  useEffect(() => {
    syncApiProviderBrandRegistry(apiProviders);
  }, [apiProviders]);

  const refreshApiProviders = useCallback(async () => {
    if (!isTauriRuntime) return;
    const seq = ++requestSeqRef.current;
    try {
      const list = await invoke<ApiProviderRecord[]>("list_api_providers_cmd");
      if (seq !== requestSeqRef.current) return;
      setApiProviders((prev) => stabilizeByKey(prev, list, (p) => p.id));
      setHasApiProviderSnapshot(true);
    } catch (err) {
      console.warn("[Qwitch] list_api_providers_cmd failed:", err);
      // 读取失败不能只留一行 console.warn：否则 API 资产页会显示成「没有 API 厂商」的空态，
      // 把故障伪装成正常状态。提示用户并保留快照未就绪标记。
      if (seq !== requestSeqRef.current) return;
      setHasApiProviderSnapshot(false);
      showToast(
        t("toast.apiProviderLoadFailed", { err: localizeBackendError(String(err)) }),
        "error"
      );
    }
  }, [isTauriRuntime, showToast]);

  useEffect(() => {
    if (!isTauriRuntime) return;
    void refreshApiProviders();
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    const scheduleRefresh = () => {
      if (
        isTrayWindow &&
        typeof document !== "undefined" &&
        document.visibilityState === "hidden"
      ) {
        trayDirtyRef.current = true;
        return;
      }
      void refreshApiProviders();
    };
    const flushTrayDirty = () => {
      if (
        !cancelled &&
        isTrayWindow &&
        trayDirtyRef.current &&
        typeof document !== "undefined" &&
        document.visibilityState === "visible"
      ) {
        trayDirtyRef.current = false;
        void refreshApiProviders();
      }
    };
    if (isTrayWindow && typeof document !== "undefined") {
      document.addEventListener("visibilitychange", flushTrayDirty);
    }
    if (isTrayWindow && typeof window !== "undefined") {
      window.addEventListener("focus", flushTrayDirty);
    }
    void listen("qwitch://api-providers-updated", () => {
      if (!cancelled) scheduleRefresh();
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch((err) => console.warn(t("dev.listenFailed", { event: "api-providers-updated" }), err));
    return () => {
      cancelled = true;
      unlisten?.();
      if (isTrayWindow && typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", flushTrayDirty);
      }
      if (isTrayWindow && typeof window !== "undefined") {
        window.removeEventListener("focus", flushTrayDirty);
      }
    };
  }, [isTauriRuntime, isTrayWindow, refreshApiProviders]);

  const saveApiProvider = useCallback(
    async (input: SaveApiProviderInput): Promise<ApiProviderRecord | null> => {
      if (!isTauriRuntime) {
        const now = new Date().toISOString();
        const slug = (input.id ?? `api_${input.name.toLowerCase().replace(/[^a-z0-9]+/g, "_")}`).replace(/^_+/, "");
        const rec: ApiProviderRecord = {
          id: slug.startsWith("api_") ? slug : `api_${slug}`,
          name: input.name,
          presetId: input.presetId,
          baseUrl: input.baseUrl,
          wireProtocol: input.wireProtocol,
          authScheme: input.authScheme,
          authHeaderName: input.authHeaderName,
          extraHeaders: input.extraHeaders,
          modelsPath: input.modelsPath,
          manualModels: input.manualModels,
          allowLanHttp: input.allowLanHttp,
          accentColor: input.accentColor,
          icon: input.icon,
          enabled: input.enabled ?? true,
          createdAt: now,
          updatedAt: now,
        };
        setApiProviders((prev) => {
          const idx = prev.findIndex((p) => p.id === rec.id);
          if (idx >= 0) {
            const copy = [...prev];
            copy[idx] = { ...copy[idx], ...rec, createdAt: copy[idx].createdAt };
            return copy;
          }
          return [...prev, rec];
        });
        showToast(t("toast.apiProviderSaved", { name: rec.name }), "success");
        return rec;
      }
      try {
        const saved = await invoke<ApiProviderRecord>("save_api_provider_cmd", { input });
        await Promise.all([refreshApiProviders(), refreshAccounts()]);
        showToast(t("toast.apiProviderSaved", { name: saved.name }), "success");
        return saved;
      } catch (err) {
        showToast(t("toast.apiProviderSaveFailed", { err: localizeBackendError(String(err)) }), "error");
        return null;
      }
    },
    [isTauriRuntime, refreshAccounts, refreshApiProviders, showToast]
  );

  const deleteApiProvider = useCallback(
    async (id: string, purgeUsage = false): Promise<boolean> => {
      if (!isTauriRuntime) {
        setApiProviders((prev) => prev.filter((p) => p.id !== id));
        showToast(t("toast.apiProviderDeleted"), "success");
        return true;
      }
      try {
        // purgeUsage 是"连历史用量一起删"的显式选择：默认保留账本，
        // 避免用户只是想删一个厂商配置，却把过去的花费记录也抹掉了。
        await invoke("delete_api_provider_cmd", { id, purgeUsage });
        await Promise.all([refreshApiProviders(), refreshAccounts()]);
        showToast(t("toast.apiProviderDeletedWithKeys"), "success");
        return true;
      } catch (err) {
        showToast(t("toast.apiDeleteFailed", { err: localizeBackendError(String(err)) }), "error");
        return false;
      }
    },
    [isTauriRuntime, refreshAccounts, refreshApiProviders, showToast]
  );

  const toggleApiProvider = useCallback(
    async (id: string, enabled: boolean): Promise<void> => {
      if (!isTauriRuntime) {
        setApiProviders((prev) =>
          prev.map((p) => (p.id === id ? { ...p, enabled } : p))
        );
        return;
      }
      const seq = ++requestSeqRef.current;
      try {
        const list = await invoke<ApiProviderRecord[]>("toggle_api_provider_cmd", {
          id,
          enabled,
        });
        if (seq === requestSeqRef.current) {
          setApiProviders((prev) => stabilizeByKey(prev, list, (p) => p.id));
        }
      } catch (err) {
        showToast(t("toast.apiToggleFailed", { err: localizeBackendError(String(err)) }), "error");
      }
    },
    [isTauriRuntime, showToast]
  );

  const testApiProvider = useCallback(
    async (input: ApiProviderTestInput): Promise<ApiProviderTestResult> => {
      if (!isTauriRuntime) {
        const endpointPreview = buildUpstreamEndpointPreview(
          input.baseUrl,
          input.wireProtocol
        );
        return {
          ok: true,
          latencyMs: 145,
          discoveredModels: [
            {
              id: "deepseek-chat",
              displayName: "DeepSeek Chat",
              vendorWireId: "deepseek-chat",
              family: "DeepSeek",
              source: "live",
            },
          ],
          modelCount: 1,
          endpointPreview,
        };
      }
      const res = await invoke<ApiProviderTestResult>("test_api_provider_cmd", { input });
      if (input.providerId) {
        void refreshApiProviders();
      }
      return res;
    },
    [isTauriRuntime, refreshApiProviders]
  );

  const addApiProviderKey = useCallback(
    async (input: AddApiProviderKeyInput): Promise<AccountSummary | null> => {
      if (!isTauriRuntime) {
        showToast(t("toast.apiKeyAddedPreview", { preview: maskApiKeyPreview(input.apiKey) }), "success");
        return null;
      }
      try {
        const acc = await invoke<AccountSummary>("add_api_provider_key_cmd", { input });
        await refreshAccounts();
        showToast(t("toast.apiKeyAddedLabel", { label: acc.label }), "success");
        return acc;
      } catch (err) {
        showToast(t("toast.apiKeyAddFailed", { err: localizeBackendError(String(err)) }), "error");
        return null;
      }
    },
    [isTauriRuntime, refreshAccounts, showToast]
  );

  const updateApiProviderKey = useCallback(
    async (input: UpdateApiProviderKeyInput): Promise<AccountSummary | null> => {
      if (!isTauriRuntime) {
        showToast(t("toast.apiKeyUpdated"), "success");
        return null;
      }
      try {
        const acc = await invoke<AccountSummary>("update_api_provider_key_cmd", { input });
        await refreshAccounts();
        showToast(t("toast.apiKeyUpdatedLabel", { label: acc.label }), "success");
        return acc;
      } catch (err) {
        showToast(t("toast.apiKeyUpdateFailed", { err: localizeBackendError(String(err)) }), "error");
        return null;
      }
    },
    [isTauriRuntime, refreshAccounts, showToast]
  );

  const saveApiProviderModels = useCallback(
    async (id: string, models: ApiManualModelEntry[]): Promise<boolean> => {
      if (!isTauriRuntime) {
        setApiProviders((prev) =>
          prev.map((p) => (p.id === id ? { ...p, manualModels: models } : p))
        );
        showToast(t("toast.apiModelsSaved", { count: models.length }), "success");
        return true;
      }
      try {
        await invoke<ApiProviderRecord>("save_api_provider_models_cmd", {
          id,
          models,
        });
        await refreshApiProviders();
        showToast(t("toast.apiCustomModelsSaved", { count: models.length }), "success");
        return true;
      } catch (err) {
        showToast(t("toast.apiModelsSaveFailed", { err: localizeBackendError(String(err)) }), "error");
        return false;
      }
    },
    [isTauriRuntime, refreshApiProviders, showToast]
  );

  return {
    apiProviders,
    hasApiProviderSnapshot,
    refreshApiProviders,
    saveApiProvider,
    deleteApiProvider,
    toggleApiProvider,
    testApiProvider,
    addApiProviderKey,
    updateApiProviderKey,
    saveApiProviderModels,
  };
}
