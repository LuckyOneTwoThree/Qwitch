import { useEffect, useMemo, useState } from "react";
import {
  CheckCircle2,
  Edit3,
  Eye,
  EyeOff,
  KeyRound,
  Loader2,
  PlugZap,
  Plus,
  Power,
  Search,
  ShieldAlert,
  Sparkles,
  Trash2,
  X,
  Minus,
} from "lucide-react";
import { useFeedback, useQwitch } from "../../context/QwitchContext";
import {
  API_PROVIDER_PRESETS,
  API_PROVIDER_PRESET_CATEGORIES,
  buildUpstreamEndpointPreview,
  parseApiKeyLines,
  protocolShortLabel,
  type ApiManualModelEntry,
  type ApiProviderPresetCategory,
  type ApiProviderRecord,
} from "../../types/apiProvider";
import type { AccountSummary } from "../../types/qwitch";
import { ApiProviderModal } from "../../components/api/ApiProviderModal";
import { ApiProviderIcon } from "../../components/ApiProviderIcon";
import { ConfirmDialog } from "../../components/ui/ConfirmDialog";
import { Modal } from "../../components/ui/Modal";
import { useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";

export function ApiAssetsView({
  selectedProviderId,
  onSelectProvider,
  createTriggerSeq = 0,
  onCreateTriggerConsumed,
}: {
  selectedProviderId: string | null;
  onSelectProvider: (id: string | null) => void;
  createTriggerSeq?: number;
  onCreateTriggerConsumed?: () => void;
}) {
  const {
    apiProviders = [],
    accounts = [],
    isInitializing = false,
    toggleApiProvider,
    deleteApiProvider,
    testApiProvider,
    addApiProviderKey,
    updateApiProviderKey,
    saveApiProviderModels,
    toggleAccountDisabled,
    deleteAccount,
  } = useQwitch();
  const { showToast } = useFeedback();
  const { t } = useI18n();

  const [providerModalOpen, setProviderModalOpen] = useState(false);
  const [editingProvider, setEditingProvider] = useState<ApiProviderRecord | null>(null);
  const [initialPresetId, setInitialPresetId] = useState<string | null>(null);

  // 「新建资产」是一次性脉冲：父级把 createTriggerSeq 置为 >0 表示「请打开新建弹窗」，
  // 这里消费后立刻回调归零。不能用「记住已消费过的序号」来去重——父级每次都是
  // 0 → 1（归零后再 +1），序号会重复，去重反而让第二次点击彻底失效。
  useEffect(() => {
    if (createTriggerSeq > 0) {
      setEditingProvider(null);
      setInitialPresetId("deepseek");
      setProviderModalOpen(true);
      onCreateTriggerConsumed?.();
    }
  }, [createTriggerSeq, onCreateTriggerConsumed]);
  const [testingId, setTestingId] = useState<string | null>(null);
  const [testingKeyId, setTestingKeyId] = useState<string | null>(null);
  const [keyTestResults, setKeyTestResults] = useState<
    Record<
      string,
      { ok: boolean; latencyMs: number; error?: string; credentialRejected?: boolean }
    >
  >({});
  const [presetCategory, setPresetCategory] = useState<"all" | ApiProviderPresetCategory>("all");
  const [deleteTarget, setDeleteTarget] = useState<ApiProviderRecord | null>(null);
  const [deleteKeyTarget, setDeleteKeyTarget] = useState<AccountSummary | null>(null);

  // 追加/编辑 Key 弹窗
  const [keyModal, setKeyModal] = useState<{
    mode: "add" | "edit";
    provider: ApiProviderRecord;
    account?: AccountSummary;
  } | null>(null);
  const [keyLabel, setKeyLabel] = useState("");
  const [keySecret, setKeySecret] = useState("");
  const [showKeySecret, setShowKeySecret] = useState(false);
  const [keySaving, setKeySaving] = useState(false);
  const [providerSearch, setProviderSearch] = useState("");
  const [expandedModelInputIds, setExpandedModelInputIds] = useState<Set<string>>(() => new Set());

  // 单厂商下手动模型维护：按 provider id 分桶存储，避免「全部厂商」视图下
  // 多个输入框共享同一 state 导致互相串扰
  const [manualInputs, setManualInputs] = useState<Record<string, string>>({});
  const manualInputFor = (providerId: string) => manualInputs[providerId] ?? "";

  const keysByProvider = useMemo(() => {
    const map = new Map<string, AccountSummary[]>();
    for (const acc of accounts) {
      const list = map.get(acc.toolId) ?? [];
      list.push(acc);
      map.set(acc.toolId, list);
    }
    return map;
  }, [accounts]);

  const directoryProviders = useMemo(() => {
    const q = providerSearch.trim().toLowerCase();
    if (!q) return apiProviders;
    return apiProviders.filter(
      (p) =>
        p.name.toLowerCase().includes(q) ||
        p.baseUrl.toLowerCase().includes(q) ||
        p.wireProtocol.toLowerCase().includes(q) ||
        p.manualModels.some((m) => m.id.toLowerCase().includes(q))
    );
  }, [apiProviders, providerSearch]);

  const activeProvider = useMemo(() => {
    if (selectedProviderId) {
      const matched = directoryProviders.find((p) => p.id === selectedProviderId);
      if (matched) return matched;
    }
    return directoryProviders[0] ?? null;
  }, [directoryProviders, selectedProviderId]);

  const openCreateModal = (presetId?: string) => {
    setEditingProvider(null);
    setInitialPresetId(presetId ?? "deepseek");
    setProviderModalOpen(true);
  };

  const openEditModal = (provider: ApiProviderRecord) => {
    setEditingProvider(provider);
    setInitialPresetId(null);
    setProviderModalOpen(true);
  };

  const handleTestSingleKey = async (provider: ApiProviderRecord, acc: AccountSummary) => {
    if (testingId || testingKeyId) return;
    setTestingKeyId(acc.id);
    try {
      const res = await testApiProvider({
        providerId: provider.id,
        accountId: acc.id,
        baseUrl: provider.baseUrl,
        wireProtocol: provider.wireProtocol,
        authScheme: provider.authScheme,
        authHeaderName: provider.authHeaderName,
        extraHeaders: provider.extraHeaders,
        modelsPath: provider.modelsPath,
        allowLanHttp: provider.allowLanHttp,
      });
      setKeyTestResults((prev) => ({
        ...prev,
        [acc.id]: {
          ok: res.ok,
          latencyMs: res.latencyMs,
          error: res.error,
          credentialRejected: res.credentialRejected,
        },
      }));
      if (res.ok) {
        showToast(
          t("api.toastTestOk", {
            name: acc.label,
            ms: res.latencyMs,
            count: res.modelCount,
          }),
          "success"
        );
      } else {
        showToast(
          t("api.toastTestAnomaly", {
            name: acc.label,
            error: res.error || t("api.toastConnectionFailed"),
          }),
          "warning"
        );
      }
    } catch (err) {
      setKeyTestResults((prev) => ({
        ...prev,
        [acc.id]: { ok: false, latencyMs: 0, error: localizeBackendError(String(err)) },
      }));
      showToast(t("api.toastTestFailed", { err: localizeBackendError(String(err)) }), "error");
    } finally {
      setTestingKeyId(null);
    }
  };

  const handleTestExisting = async (provider: ApiProviderRecord) => {
    if (testingId || testingKeyId) return;
    const providerKeys = (keysByProvider.get(provider.id) ?? []).filter(
      (k) => k.status !== "disabled"
    );
    setTestingId(provider.id);
    try {
      if (providerKeys.length === 0) {
        const res = await testApiProvider({
          providerId: provider.id,
          baseUrl: provider.baseUrl,
          wireProtocol: provider.wireProtocol,
          authScheme: provider.authScheme,
          authHeaderName: provider.authHeaderName,
          extraHeaders: provider.extraHeaders,
          modelsPath: provider.modelsPath,
          allowLanHttp: provider.allowLanHttp,
        });
        if (res.ok) {
          showToast(
            t("api.toastTestOk", {
              name: provider.name,
              ms: res.latencyMs,
              count: res.modelCount,
            }),
            "success"
          );
        } else {
          showToast(
            t("api.toastTestAnomaly", {
              name: provider.name,
              error: res.error || t("api.toastConnectionFailed"),
            }),
            "warning"
          );
        }
        return;
      }

      let okCount = 0;
      let failCount = 0;
      for (const acc of providerKeys) {
        setTestingKeyId(acc.id);
        // 单把失败不能中断整批：一把 Key 的 IPC 异常不应该让后面几把连测都没跑
        try {
          const res = await testApiProvider({
            providerId: provider.id,
            accountId: acc.id,
            baseUrl: provider.baseUrl,
            wireProtocol: provider.wireProtocol,
            authScheme: provider.authScheme,
            authHeaderName: provider.authHeaderName,
            extraHeaders: provider.extraHeaders,
            modelsPath: provider.modelsPath,
            allowLanHttp: provider.allowLanHttp,
          });
          setKeyTestResults((prev) => ({
            ...prev,
            [acc.id]: {
              ok: res.ok,
              latencyMs: res.latencyMs,
              error: res.error,
              credentialRejected: res.credentialRejected,
            },
          }));
          if (res.ok) okCount += 1;
          else failCount += 1;
        } catch (err) {
          setKeyTestResults((prev) => ({
            ...prev,
            [acc.id]: { ok: false, latencyMs: 0, error: localizeBackendError(String(err)) },
          }));
          failCount += 1;
        }
      }
      if (failCount === 0) {
        showToast(t("api.batchKeysAllOk", { total: okCount }), "success");
      } else {
        showToast(
          t("api.batchKeySummary", {
            ok: okCount,
            total: providerKeys.length,
            failed: failCount,
          }),
          okCount > 0 ? "warning" : "error"
        );
      }
    } catch (err) {
      showToast(t("api.toastTestFailed", { err: localizeBackendError(String(err)) }), "error");
    } finally {
      setTestingKeyId(null);
      setTestingId(null);
    }
  };

  const handleSubmitKeyModal = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!keyModal || keySaving) return;
    setKeySaving(true);
    try {
      if (keyModal.mode === "add") {
        const entries = parseApiKeyLines(keySecret, keyLabel);
        if (entries.length === 0) {
          showToast(t("api.toastMissingKeyInput"), "warning");
          return;
        }
        if (entries.length === 1) {
          const ok = await addApiProviderKey({
            providerId: keyModal.provider.id,
            label: entries[0].label,
            apiKey: entries[0].apiKey,
          });
          if (ok !== null) {
            setKeyModal(null);
          }
          return;
        }
        let added = 0;
        let skipped = 0;
        for (const entry of entries) {
          const ok = await addApiProviderKey({
            providerId: keyModal.provider.id,
            label: entry.label,
            apiKey: entry.apiKey,
          });
          if (ok !== null) added += 1;
          else skipped += 1;
        }
        showToast(t("api.batchAddSummary", { added, skipped }), added > 0 ? "success" : "warning");
        if (added > 0) {
          setKeyModal(null);
        }
      } else if (keyModal.account) {
        const ok = await updateApiProviderKey({
          accountId: keyModal.account.id,
          label: keyLabel.trim() || undefined,
          apiKey: keySecret.trim() || undefined,
        });
        if (ok !== null) {
          setKeyModal(null);
        }
      }
    } finally {
      setKeySaving(false);
    }
  };

  const handleAddManualModels = async (provider: ApiProviderRecord) => {
    const tokens = manualInputFor(provider.id)
      .split(/[\n,]+/)
      .map((s) => s.trim())
      .filter(Boolean);
    if (tokens.length === 0) {
      showToast(t("api.toastMissingModels"), "warning");
      return;
    }
    const existingIds = new Set(provider.manualModels.map((m) => m.id));
    const next: ApiManualModelEntry[] = [...provider.manualModels];
    for (const id of tokens) {
      if (!existingIds.has(id)) {
        existingIds.add(id);
        next.push({ id });
      }
    }
    const ok = await saveApiProviderModels(provider.id, next);
    if (ok) {
      setManualInputs((m) => ({ ...m, [provider.id]: "" }));
    }
  };

  const handleRemoveManualModel = async (
    provider: ApiProviderRecord,
    modelId: string
  ) => {
    const next = provider.manualModels.filter((m) => m.id !== modelId);
    await saveApiProviderModels(provider.id, next);
  };

  return (
    <div
      data-view-root
      className={
        !isInitializing && apiProviders.length > 0
          ? "flex min-h-0 flex-1 flex-col"
          : "space-y-4"
      }
    >
      {isInitializing ? (
        <div
          role="status"
          aria-busy="true"
          aria-label={t("api.loadingAria")}
          className="space-y-2.5 rounded-2xl border border-zinc-200/70 bg-white/70 p-4 dark:border-white/12 dark:bg-zinc-900/40"
        >
          <div className="skeleton h-4 w-44 rounded" />
          <div className="skeleton h-9 w-full rounded-lg" />
          <div className="skeleton h-9 w-4/5 rounded-lg" />
        </div>
      ) : apiProviders.length === 0 ? (
        <div className="rounded-2xl border border-dashed border-zinc-300/90 bg-white/70 p-6 dark:border-white/12 dark:bg-zinc-900/40">
          <div className="mb-4 flex items-center gap-3">
            <div className="flex h-10 w-10 items-center justify-center rounded-xl bg-brand-600/12 text-brand-700 dark:bg-brand-400/15 dark:text-brand-300">
              <KeyRound className="h-5 w-5" aria-hidden="true" />
            </div>
            <div>
              <h2 className="text-sm font-semibold text-zinc-900 dark:text-zinc-50">
                {t("api.emptyTitle")}
              </h2>
              <p className="text-xs text-zinc-500 dark:text-zinc-400">
                {t("api.emptySubtitle")}
              </p>
            </div>
          </div>
          <div className="mb-3 flex flex-wrap gap-1.5">
            <button
              type="button"
              onClick={() => setPresetCategory("all")}
              className={`chip ${presetCategory === "all" ? "chip-active" : ""}`}
            >
              {t("api.filterAllCount", { count: API_PROVIDER_PRESETS.length })}
            </button>
            {API_PROVIDER_PRESET_CATEGORIES.map((cat) => (
              <button
                key={cat.id}
                type="button"
                onClick={() => setPresetCategory(cat.id)}
                className={`chip ${presetCategory === cat.id ? "chip-active" : ""}`}
              >
                {cat.label}
              </button>
            ))}
          </div>
          <div className="grid grid-cols-2 gap-2 sm:grid-cols-3 lg:grid-cols-4">
            {(presetCategory === "all"
              ? API_PROVIDER_PRESETS
              : API_PROVIDER_PRESETS.filter((p) => p.category === presetCategory)
            ).map((preset) => (
              <button
                key={preset.id}
                type="button"
                onClick={() => openCreateModal(preset.id)}
                className="flex flex-col items-start gap-1 rounded-xl border border-zinc-200/80 bg-white p-3 text-left transition hover:border-brand-500/40 hover:shadow-xs dark:border-white/[0.08] dark:bg-zinc-900 dark:hover:border-brand-400/40"
              >
                <div className="flex w-full items-center justify-between gap-1.5">
                  <div className="flex min-w-0 items-center gap-2">
                    <ApiProviderIcon
                      presetId={preset.id}
                      name={preset.name}
                      accentColor={preset.accentColor}
                      size="xs"
                    />
                    <span className="truncate text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                      {preset.name}
                    </span>
                  </div>
                  <span className="shrink-0 rounded bg-zinc-100 px-1.5 py-0.5 font-mono text-[10px] text-zinc-500 dark:bg-white/[0.06] dark:text-zinc-400">
                    {protocolShortLabel(preset.wireProtocol)}
                  </span>
                </div>
                <span className="line-clamp-1 text-[11px] text-zinc-500 dark:text-zinc-400">
                  {preset.tagline}
                </span>
              </button>
            ))}
          </div>
        </div>
      ) : (
        <div className="flex min-h-0 flex-1 flex-col bg-white dark:bg-[var(--surface-card)] @xl:flex-row @xl:overflow-hidden">
          <aside
            aria-label={t("api.providerDirectoryAria")}
            className="flex w-full shrink-0 flex-col overflow-hidden border-b border-zinc-200/70 bg-zinc-50/55 dark:border-white/[0.06] dark:bg-[var(--surface-sidebar)]/60 @xl:w-[228px] @xl:border-r @xl:border-b-0 @3xl:w-[248px]"
          >
            <div className="border-b border-zinc-200/60 p-2.5 dark:border-white/[0.06]">
              <div className="relative">
                <Search
                  className="pointer-events-none absolute top-1/2 left-2.5 h-3.5 w-3.5 -translate-y-1/2 text-zinc-400"
                  aria-hidden="true"
                />
                <input
                  type="text"
                  value={providerSearch}
                  onChange={(e) => setProviderSearch(e.target.value)}
                  placeholder={t("api.searchPlaceholder")}
                  aria-label={t("api.searchAria")}
                  className="field-input w-full py-1 pr-7 pl-8 text-xs"
                />
                {providerSearch && (
                  <button
                    type="button"
                    onClick={() => setProviderSearch("")}
                    aria-label={t("common.clearSearch")}
                    className="absolute top-1/2 right-2 -translate-y-1/2 rounded p-1 text-zinc-400 hover:text-zinc-700 dark:hover:text-zinc-200"
                  >
                    <X className="h-3 w-3" aria-hidden="true" />
                  </button>
                )}
              </div>
            </div>

            <div className="min-h-0 max-h-56 flex-1 space-y-0.5 overflow-y-auto p-1.5 @xl:max-h-none">
              {directoryProviders.length === 0 ? (
                <div className="px-3 py-6 text-center text-xs text-zinc-500 dark:text-zinc-400">
                  {t("api.noMatch", { query: providerSearch.trim() })}
                </div>
              ) : (
                directoryProviders.map((item) => {
                  const itemKeys = keysByProvider.get(item.id) ?? [];
                  const isSelected = activeProvider?.id === item.id;
                  const hasExpired = itemKeys.some((k) => k.status === "expired");
                  const hasRisk = itemKeys.some((k) => k.status === "risk_paused");
                  return (
                    <button
                      key={item.id}
                      type="button"
                      onClick={() => onSelectProvider(item.id)}
                      aria-current={isSelected ? "true" : undefined}
                      className={`relative w-full rounded-xl px-2.5 py-2 text-left transition-colors ${
                        isSelected
                          ? "bg-brand-500/[0.08] before:absolute before:top-1/2 before:left-0 before:h-5 before:w-[3px] before:-translate-y-1/2 before:rounded-full before:bg-brand-500 dark:bg-brand-400/[0.11] dark:before:bg-brand-400"
                          : "hover:bg-zinc-900/[0.035] dark:hover:bg-white/[0.045]"
                      }`}
                    >
                      <div className="flex items-center gap-2">
                        <ApiProviderIcon
                          presetId={item.presetId}
                          name={item.name}
                          accentColor={item.accentColor}
                          size="xs"
                        />
                        <span
                          className={`min-w-0 flex-1 truncate text-[13px] ${
                            isSelected
                              ? "font-semibold text-zinc-900 dark:text-zinc-50"
                              : "font-medium text-zinc-700 dark:text-zinc-200"
                          }`}
                        >
                          {item.name}
                        </span>
                        {(hasExpired || hasRisk || item.lastTestStatus === "ok") && (
                          <span
                            aria-hidden="true"
                            className={`h-1.5 w-1.5 shrink-0 rounded-full ${
                              hasExpired
                                ? "bg-rose-500"
                                : hasRisk
                                  ? "bg-amber-500"
                                  : "bg-emerald-500"
                            }`}
                          />
                        )}
                        <span
                          className={`shrink-0 text-xs tabular-nums ${
                            isSelected
                              ? "font-semibold text-brand-700 dark:text-brand-300"
                              : "text-zinc-400 dark:text-zinc-500"
                          }`}
                        >
                          {itemKeys.length}
                        </span>
                      </div>
                      <div className="mt-1 flex items-center gap-1.5 pl-6 text-[11px] text-zinc-500 dark:text-zinc-400">
                        <span>{protocolShortLabel(item.wireProtocol)}</span>
                        {!item.enabled && (
                          <span className="text-zinc-400 dark:text-zinc-500">
                            · {t("common.disabled")}
                          </span>
                        )}
                        {item.lastTestStatus === "ok" && (
                          <span className="ml-auto tabular-nums text-emerald-600 dark:text-emerald-400">
                            {item.lastTestLatencyMs ?? 0} ms
                          </span>
                        )}
                      </div>
                    </button>
                  );
                })
              )}
            </div>
          </aside>

          <div className="min-h-0 min-w-0 flex-1 overflow-y-auto p-4">
            {activeProvider && (() => {
              const provider = activeProvider;
              const keys = keysByProvider.get(provider.id) ?? [];
              const isTesting = testingId === provider.id;
              const endpointPreview = buildUpstreamEndpointPreview(
                provider.baseUrl,
                provider.wireProtocol
              );

              return (
                <section
                  key={provider.id}
                  className="space-y-0"
                >
                  <div className="flex flex-wrap items-start justify-between gap-3">
                    <div className="min-w-0 space-y-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <ApiProviderIcon
                          presetId={provider.presetId}
                          name={provider.name}
                          accentColor={provider.accentColor}
                          size="sm"
                        />
                        <h2 className="text-base font-semibold tracking-tight text-zinc-900 dark:text-zinc-50">
                          {provider.name}
                        </h2>
                        <span className="text-xs text-zinc-500 dark:text-zinc-400">
                          {protocolShortLabel(provider.wireProtocol)} ·{" "}
                          <span className="tabular-nums">
                            {t("api.keyCountBadge", { count: keys.length })}
                          </span>
                        </span>
                        {!provider.enabled && (
                          <span className="badge badge-neutral">
                            {t("common.disabled")}
                          </span>
                        )}
                        {provider.lastTestStatus === "ok" && (
                          <span className="inline-flex items-center gap-1 text-xs font-medium tabular-nums text-emerald-700 dark:text-emerald-300">
                            <CheckCircle2 className="h-3.5 w-3.5" aria-hidden="true" />
                            {provider.lastTestLatencyMs ?? 0} ms
                          </span>
                        )}
                        {provider.lastTestStatus === "failed" && (
                          <span
                            title={provider.lastTestError}
                            className="badge border-amber-500/30 bg-amber-500/10 text-amber-700 dark:text-amber-300"
                          >
                            <ShieldAlert className="h-3 w-3" aria-hidden="true" />
                            {t("api.probeAnomaly")}
                          </span>
                        )}
                      </div>
                    <div className="truncate font-mono text-[11px] text-zinc-500 dark:text-zinc-400">
                      {endpointPreview}
                    </div>
                  </div>

                  <div className="flex flex-wrap items-center gap-1.5">
                    <button
                      type="button"
                      onClick={() => handleTestExisting(provider)}
                      disabled={isTesting}
                      className="btn btn-xs btn-secondary gap-1"
                    >
                      {isTesting ? (
                        <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                      ) : (
                        <PlugZap className="h-3 w-3" aria-hidden="true" />
                      )}
                      {t("api.testSpeedProbe")}
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        setKeyLabel("");
                        setKeySecret("");
                        setShowKeySecret(false);
                        setKeyModal({ mode: "add", provider });
                      }}
                      className="btn btn-xs btn-secondary gap-1"
                    >
                      <Plus className="h-3 w-3" aria-hidden="true" />
                      {t("api.addKeyBtn")}
                    </button>
                    <button
                      type="button"
                      onClick={() => openEditModal(provider)}
                      className="btn btn-xs btn-secondary gap-1"
                    >
                      <Edit3 className="h-3 w-3" aria-hidden="true" />
                      {t("api.configure")}
                    </button>
                    <button
                      type="button"
                      onClick={() => toggleApiProvider(provider.id, !provider.enabled)}
                      title={
                        provider.enabled
                          ? t("api.disableProvider")
                          : t("api.enableProvider")
                      }
                      className="btn btn-xs btn-secondary gap-1"
                    >
                      <Power className="h-3 w-3" aria-hidden="true" />
                      {provider.enabled ? t("api.disableAction") : t("api.enableAction")}
                    </button>
                    <button
                      type="button"
                      onClick={() => setDeleteTarget(provider)}
                      title={t("api.deleteProvider")}
                      className="btn btn-xs btn-ghost text-rose-600 hover:bg-rose-500/10 dark:text-rose-400"
                    >
                      <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                    </button>
                  </div>
                </div>

                {/* 多 Key 列表 */}
                <div className="mt-3 space-y-1.5 border-t border-zinc-100 pt-3 dark:border-white/[0.06]">
                  {keys.length === 0 ? (
                    <div className="flex flex-col items-center justify-center gap-2 rounded-xl border border-dashed border-zinc-200/90 bg-zinc-50/60 px-4 py-7 text-center dark:border-white/[0.08] dark:bg-white/[0.02]">
                      <span className="flex h-8 w-8 items-center justify-center rounded-lg bg-zinc-200/70 text-zinc-500 dark:bg-white/[0.06] dark:text-zinc-400">
                        <KeyRound className="h-4 w-4" aria-hidden="true" />
                      </span>
                      <p className="text-xs text-zinc-500 dark:text-zinc-400">
                        {t("api.noKeysInline")}
                      </p>
                      <button
                        type="button"
                        onClick={() => {
                          setKeyLabel("");
                          setKeySecret("");
                          setShowKeySecret(false);
                          setKeyModal({ mode: "add", provider });
                        }}
                        className="btn btn-xs btn-primary gap-1"
                      >
                        <Plus className="h-3 w-3" aria-hidden="true" />
                        {t("api.addKeyBtn")}
                      </button>
                    </div>
                  ) : (
                    keys.map((acc) => {
                      const keyTest = keyTestResults[acc.id];
                      const isKeyTesting = testingKeyId === acc.id;
                      return (
                      <div
                        key={acc.id}
                        className="flex flex-wrap items-center justify-between gap-2 rounded-xl bg-zinc-50/90 px-3 py-2 text-xs dark:bg-white/[0.03]"
                      >
                        <div className="flex min-w-0 items-center gap-2.5">
                          <KeyRound className="h-3.5 w-3.5 shrink-0 text-zinc-400" aria-hidden="true" />
                          <span className="truncate font-medium text-zinc-800 dark:text-zinc-100">
                            {acc.label}
                          </span>
                          <span className="font-mono text-[11px] text-zinc-500 dark:text-zinc-400">
                            {acc.uidMasked}
                          </span>
                          {acc.status === "disabled" ? (
                            <span className="badge badge-neutral">{t("common.disabled")}</span>
                          ) : acc.status === "expired" ? (
                            <span
                              title={keyTest?.error}
                              className="badge border-rose-500/30 bg-rose-500/10 text-rose-700 dark:text-rose-300"
                            >
                              {t("api.keyExpired")}
                            </span>
                          ) : acc.status === "risk_paused" ? (
                            <span
                              title={keyTest?.error}
                              className="badge border-amber-500/30 bg-amber-500/10 text-amber-700 dark:text-amber-300"
                            >
                              {t("api.keyRouteError")}
                            </span>
                          ) : keyTest?.ok ? (
                            <span className="badge border-emerald-500/25 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300">
                              {t("api.keyAvailable")} · {keyTest.latencyMs} ms
                            </span>
                          ) : keyTest && !keyTest.ok ? (
                            <span
                              title={[
                                keyTest.error,
                                keyTest.credentialRejected === false
                                  ? t("api.transientFailureHint")
                                  : undefined,
                              ]
                                .filter(Boolean)
                                .join("\n")}
                              className="badge border-amber-500/30 bg-amber-500/10 text-amber-700 dark:text-amber-300"
                            >
                              {keyTest.credentialRejected === false
                                ? t("api.keyTestFailedTransient")
                                : t("api.keyRouteError")}
                            </span>
                          ) : (
                            <span className="badge badge-neutral">{t("api.keyPending")}</span>
                          )}
                        </div>
                        <div className="flex items-center gap-1.5">
                          <button
                            type="button"
                            disabled={Boolean(testingId || testingKeyId) || acc.status === "disabled"}
                            onClick={() => void handleTestSingleKey(provider, acc)}
                            className="btn btn-xs btn-ghost gap-1"
                          >
                            {isKeyTesting ? (
                              <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                            ) : (
                              <PlugZap className="h-3 w-3" aria-hidden="true" />
                            )}
                            {t("api.testSingleKey")}
                          </button>
                          <button
                            type="button"
                            onClick={() => {
                              setKeyLabel(acc.label);
                              setKeySecret("");
                              setShowKeySecret(false);
                              setKeyModal({ mode: "edit", provider, account: acc });
                            }}
                            className="btn btn-xs btn-ghost"
                          >
                            {t("api.editReplaceKey")}
                          </button>
                          <button
                            type="button"
                            onClick={() => toggleAccountDisabled(acc.id)}
                            className="btn btn-xs btn-ghost"
                          >
                            {acc.status === "disabled" ? t("api.enableKey") : t("api.disableKey")}
                          </button>
                          <button
                            type="button"
                            onClick={() => setDeleteKeyTarget(acc)}
                            className="btn btn-xs btn-ghost text-rose-600 dark:text-rose-400"
                          >
                            {t("api.removeKey")}
                          </button>
                        </div>
                      </div>
                      );
                    })
                  )}
                </div>

                {/* 自定义/维护的模型清单 */}
                <div className="mt-3 rounded-xl border border-zinc-200/70 bg-zinc-50/55 p-3 dark:border-white/[0.06] dark:bg-white/[0.02]">
                  <div className="mb-2 flex items-center justify-between gap-2">
                    <div className="flex items-center gap-1.5 text-xs font-medium text-zinc-700 dark:text-zinc-200">
                      <Sparkles className="h-3.5 w-3.5 text-brand-600 dark:text-brand-400" aria-hidden="true" />
                      <span>{t("api.manualModelsTitle", { count: provider.manualModels.length })}</span>
                    </div>
                    {selectedProviderId !== provider.id && provider.manualModels.length > 0 && (
                      <button
                        type="button"
                        onClick={() =>
                          setExpandedModelInputIds((prev) => {
                            const next = new Set(prev);
                            if (next.has(provider.id)) next.delete(provider.id);
                            else next.add(provider.id);
                            return next;
                          })
                        }
                        aria-expanded={expandedModelInputIds.has(provider.id)}
                        className="btn btn-xs btn-ghost gap-1"
                      >
                        {expandedModelInputIds.has(provider.id) ? (
                          <Minus className="h-3 w-3" aria-hidden="true" />
                        ) : (
                          <Plus className="h-3 w-3" aria-hidden="true" />
                        )}
                        {expandedModelInputIds.has(provider.id) ? t("api.collapse") : t("api.addModel")}
                      </button>
                    )}
                  </div>
                  {provider.manualModels.length > 0 && (
                    <div className="mb-2.5 flex flex-wrap gap-1.5">
                      {provider.manualModels.map((m) => (
                        <span
                          key={m.id}
                          className="inline-flex items-center gap-1 rounded-lg border border-zinc-200/80 bg-zinc-50 px-2 py-0.5 font-mono text-[11px] text-zinc-700 dark:border-white/[0.08] dark:bg-zinc-900 dark:text-zinc-200"
                        >
                          {m.id}
                          <button
                            type="button"
                            aria-label={`${t("common.delete")} ${m.id}`}
                            onClick={() => handleRemoveManualModel(provider, m.id)}
                            className="ml-0.5 text-zinc-400 hover:text-rose-500"
                          >
                            ×
                          </button>
                        </span>
                      ))}
                    </div>
                  )}
                  {(selectedProviderId === provider.id ||
                    provider.manualModels.length === 0 ||
                    expandedModelInputIds.has(provider.id)) && (
                    <div className="flex flex-wrap items-center gap-2">
                      <input
                        type="text"
                        value={manualInputFor(provider.id)}
                        onChange={(e) =>
                          setManualInputs((m) => ({
                            ...m,
                            [provider.id]: e.target.value,
                          }))
                        }
                        placeholder={t("api.manualModelsPlaceholder")}
                        className="field-input min-w-[240px] flex-1 font-mono text-xs"
                      />
                      <button
                        type="button"
                        onClick={() => handleAddManualModels(provider)}
                        className="btn btn-xs btn-secondary"
                      >
                        {t("api.addToCatalog")}
                      </button>
                    </div>
                  )}
                </div>
                  </section>
              );
            })()}
          </div>
        </div>
      )}

      <ApiProviderModal
        open={providerModalOpen}
        onClose={() => setProviderModalOpen(false)}
        editingProvider={editingProvider}
        initialPresetId={initialPresetId}
        onSaved={(saved) => onSelectProvider(saved.id)}
      />

      <Modal
        open={Boolean(keyModal)}
        onClose={() => setKeyModal(null)}
        disableClose={keySaving}
        labelledBy="api-key-modal-title"
        flush
        maxWidthClass="max-w-md"
      >
        {keyModal && (
          <form onSubmit={handleSubmitKeyModal}>
            <div className="border-b border-zinc-200/70 px-5 py-3.5 dark:border-white/[0.08]">
              <h3 id="api-key-modal-title" className="text-sm font-semibold text-zinc-900 dark:text-zinc-50">
                {keyModal.mode === "add"
                  ? `${t("api.addKeyBtn")} · ${keyModal.provider.name}`
                  : `${t("common.edit")} · ${keyModal.account?.label}`}
              </h3>
            </div>
            <div className="space-y-3 px-5 py-4">
              <div>
                <label className="mb-1 block text-xs font-medium text-zinc-700 dark:text-zinc-200">
                  {t("card.aliasBadge")}
                </label>
                <input
                  type="text"
                  value={keyLabel}
                  onChange={(e) => setKeyLabel(e.target.value)}
                  placeholder={t("api.keyAliasPlaceholder")}
                  className="field-input w-full text-xs"
                />
              </div>
              <div>
                <label className="mb-1 block text-xs font-medium text-zinc-700 dark:text-zinc-200">
                  API Key
                </label>
                {keyModal.mode === "add" ? (
                  <>
                    <textarea
                      rows={3}
                      value={keySecret}
                      onChange={(e) => setKeySecret(e.target.value)}
                      placeholder={t("api.multiKeyPlaceholder")}
                      autoComplete="off"
                      className="field-input w-full font-mono text-xs"
                    />
                    <p className="mt-1 text-[11px] text-zinc-500 dark:text-zinc-400">
                      {t("api.multiKeyHint")}
                    </p>
                  </>
                ) : (
                  <div className="relative">
                    <input
                      type={showKeySecret ? "text" : "password"}
                      value={keySecret}
                      onChange={(e) => setKeySecret(e.target.value)}
                      placeholder={t("api.keySecretPlaceholder")}
                      autoComplete="off"
                      className="field-input w-full pr-8 font-mono text-xs"
                    />
                    <button
                      type="button"
                      onClick={() => setShowKeySecret((v) => !v)}
                      aria-label={
                        showKeySecret ? t("api.hideKeyAria") : t("api.showKeyAria")
                      }
                      className="absolute top-1/2 right-2 -translate-y-1/2 rounded p-1 text-zinc-400 transition hover:bg-zinc-200/70 hover:text-zinc-700 dark:hover:bg-zinc-700 dark:hover:text-zinc-200"
                    >
                      {showKeySecret ? (
                        <EyeOff className="h-3.5 w-3.5" aria-hidden="true" />
                      ) : (
                        <Eye className="h-3.5 w-3.5" aria-hidden="true" />
                      )}
                    </button>
                  </div>
                )}
              </div>
            </div>
            <div className="flex justify-end gap-2 border-t border-zinc-200/70 px-5 py-3 dark:border-white/[0.08]">
              <button
                type="button"
                disabled={keySaving}
                onClick={() => setKeyModal(null)}
                className="btn btn-sm btn-secondary"
              >
                {t("common.cancel")}
              </button>
              <button type="submit" disabled={keySaving} className="btn btn-sm btn-primary">
                {keyModal.mode === "add" ? t("api.confirmAddKey") : t("common.save")}
              </button>
            </div>
          </form>
        )}
      </Modal>

      <ConfirmDialog
        open={Boolean(deleteTarget)}
        title={t("api.deleteProviderConfirmTitle", { name: deleteTarget?.name ?? "" })}
        description={t("api.deleteProviderConfirmDesc", {
          count: deleteTarget ? (keysByProvider.get(deleteTarget.id)?.length ?? 0) : 0,
        })}
        confirmLabel={t("card.deleteConfirm")}
        danger
        onCancel={() => setDeleteTarget(null)}
        onConfirm={() => {
          if (deleteTarget) {
            const id = deleteTarget.id;
            setDeleteTarget(null);
            void deleteApiProvider(id).then((ok) => {
              if (ok && selectedProviderId === id) {
                onSelectProvider(null);
              }
            });
          }
        }}
      />

      <ConfirmDialog
        open={Boolean(deleteKeyTarget)}
        title={t("api.deleteKeyConfirmTitle", { label: deleteKeyTarget?.label ?? "" })}
        description={t("api.deleteKeyConfirmDesc")}
        confirmLabel={t("card.deleteConfirm")}
        danger
        onCancel={() => setDeleteKeyTarget(null)}
        onConfirm={() => {
          if (deleteKeyTarget) {
            const id = deleteKeyTarget.id;
            setDeleteKeyTarget(null);
            void deleteAccount(id);
          }
        }}
      />
    </div>
  );
}
