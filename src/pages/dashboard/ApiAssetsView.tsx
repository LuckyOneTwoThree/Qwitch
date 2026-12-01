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
} from "lucide-react";
import { useQwitch } from "../../context/QwitchContext";
import {
  API_PROVIDER_PRESETS,
  API_PROVIDER_PRESET_CATEGORIES,
  buildUpstreamEndpointPreview,
  protocolShortLabel,
  type ApiManualModelEntry,
  type ApiProviderPresetCategory,
  type ApiProviderRecord,
} from "../../types/apiProvider";
import type { AccountSummary } from "../../types/qwitch";
import { ApiProviderModal } from "../../components/api/ApiProviderModal";
import { ConfirmDialog } from "../../components/ui/ConfirmDialog";
import { Modal } from "../../components/ui/Modal";
import { useI18n } from "../../i18n";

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
    showToast,
  } = useQwitch();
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

  const visibleProviders = useMemo(() => {
    if (selectedProviderId) {
      return apiProviders.filter((p) => p.id === selectedProviderId);
    }
    const q = providerSearch.trim().toLowerCase();
    if (!q) return apiProviders;
    return apiProviders.filter(
      (p) =>
        p.name.toLowerCase().includes(q) ||
        p.baseUrl.toLowerCase().includes(q) ||
        p.wireProtocol.toLowerCase().includes(q) ||
        p.manualModels.some((m) => m.id.toLowerCase().includes(q))
    );
  }, [apiProviders, selectedProviderId, providerSearch]);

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

  const handleTestExisting = async (provider: ApiProviderRecord) => {
    if (testingId) return;
    setTestingId(provider.id);
    try {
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
    } catch (err) {
      showToast(t("api.toastTestFailed", { err: String(err) }), "error");
    } finally {
      setTestingId(null);
    }
  };

  const handleSubmitKeyModal = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!keyModal || keySaving) return;
    setKeySaving(true);
    try {
      if (keyModal.mode === "add") {
        if (!keySecret.trim()) {
          showToast(t("api.toastMissingKeyInput"), "warning");
          return;
        }
        const ok = await addApiProviderKey({
          providerId: keyModal.provider.id,
          label: keyLabel.trim() || undefined,
          apiKey: keySecret.trim(),
        });
        if (ok !== null) {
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
    <div className="space-y-4">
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
      ) : apiProviders.length === 0 && !selectedProviderId ? (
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
                    <span
                      className="h-2.5 w-2.5 shrink-0 rounded-full"
                      style={{ backgroundColor: preset.accentColor }}
                      aria-hidden="true"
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
        <div className="space-y-3">
          {!selectedProviderId && apiProviders.length >= 3 && (
            <div className="relative max-w-sm">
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
                className="field-input w-full py-1.5 pr-8 pl-8"
              />
              {providerSearch && (
                <button
                  type="button"
                  onClick={() => setProviderSearch("")}
                  aria-label={t("common.clearSearch")}
                  className="absolute top-1/2 right-2 -translate-y-1/2 rounded p-0.5 text-zinc-400 hover:text-zinc-700 dark:hover:text-zinc-200"
                >
                  <X className="h-3.5 w-3.5" aria-hidden="true" />
                </button>
              )}
            </div>
          )}
          {visibleProviders.length === 0 && providerSearch.trim() && (
            <div className="rounded-2xl border border-dashed border-zinc-300/80 bg-white/50 px-6 py-10 text-center text-xs text-zinc-500 dark:border-zinc-700/70 dark:bg-zinc-900/30 dark:text-zinc-400">
              {t("api.noMatch", { query: providerSearch.trim() })}
            </div>
          )}
          {visibleProviders.map((provider) => {
            const keys = keysByProvider.get(provider.id) ?? [];
            const isTesting = testingId === provider.id;
            const endpointPreview = buildUpstreamEndpointPreview(
              provider.baseUrl,
              provider.wireProtocol
            );

            return (
              <section
                key={provider.id}
                className="surface-card p-4"
              >
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="min-w-0 space-y-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span
                        className="h-2.5 w-2.5 shrink-0 rounded-full"
                        style={{ backgroundColor: provider.accentColor || "#4d6bfe" }}
                        aria-hidden="true"
                      />
                      <button
                        type="button"
                        onClick={() => onSelectProvider(provider.id)}
                        className="text-sm font-semibold text-zinc-900 hover:text-brand-700 dark:text-zinc-50 dark:hover:text-brand-300"
                      >
                        {provider.name}
                      </button>
                      <span className="badge badge-neutral">
                        {protocolShortLabel(provider.wireProtocol)}
                      </span>
                      <span className="badge badge-neutral">
                        {t("api.keyCountBadge", { count: keys.length })}
                      </span>
                      {!provider.enabled && (
                        <span className="badge border-zinc-300 bg-zinc-100 text-zinc-600 dark:border-zinc-700 dark:bg-zinc-800 dark:text-zinc-400">
                          {t("common.disabled")}
                        </span>
                      )}
                      {provider.lastTestStatus === "ok" && (
                        <span className="badge border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300">
                          <CheckCircle2 className="h-3 w-3" aria-hidden="true" />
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
                    <div className="text-xs text-zinc-500 dark:text-zinc-400">
                      {t("api.noKeysInline")}
                    </div>
                  ) : (
                    keys.map((acc) => (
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
                            <span className="badge border-rose-500/30 bg-rose-500/10 text-rose-700 dark:text-rose-300">
                              {t("api.keyExpired")}
                            </span>
                          ) : (
                            <span className="badge border-emerald-500/25 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300">
                              {t("api.keyAvailable")}
                            </span>
                          )}
                        </div>
                        <div className="flex items-center gap-1.5">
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
                    ))
                  )}
                </div>

                {/* 自定义/维护的模型清单 */}
                <div className="mt-3 border-t border-zinc-100 pt-3 dark:border-white/[0.06]">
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
                        className="btn btn-xs btn-ghost gap-1"
                      >
                        <Plus className="h-3 w-3" aria-hidden="true" />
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
          })}
        </div>
      )}

      <ApiProviderModal
        open={providerModalOpen}
        onClose={() => setProviderModalOpen(false)}
        editingProvider={editingProvider}
        initialPresetId={initialPresetId}
      />

      <Modal
        open={Boolean(keyModal)}
        onClose={() => setKeyModal(null)}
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
                <div className="relative">
                  <input
                    type={showKeySecret ? "text" : "password"}
                    value={keySecret}
                    onChange={(e) => setKeySecret(e.target.value)}
                    placeholder="sk-..."
                    autoComplete="off"
                    className="field-input w-full pr-8 font-mono text-xs"
                  />
                  <button
                    type="button"
                    onClick={() => setShowKeySecret((v) => !v)}
                    aria-label="API Key"
                    className="absolute top-1/2 right-2 -translate-y-1/2 rounded p-0.5 text-zinc-400 hover:text-zinc-700 dark:hover:text-zinc-200"
                  >
                    {showKeySecret ? (
                      <EyeOff className="h-3.5 w-3.5" aria-hidden="true" />
                    ) : (
                      <Eye className="h-3.5 w-3.5" aria-hidden="true" />
                    )}
                  </button>
                </div>
              </div>
            </div>
            <div className="flex justify-end gap-2 border-t border-zinc-200/70 px-5 py-3 dark:border-white/[0.08]">
              <button
                type="button"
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
