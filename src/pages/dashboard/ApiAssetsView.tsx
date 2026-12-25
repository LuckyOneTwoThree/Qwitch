import { useEffect, useMemo, useRef, useState } from "react";
import {
  Check,
  CheckCircle2,
  Copy,
  Edit3,
  Eye,
  EyeOff,
  KeyRound,
  Loader2,
  Lock,
  Pencil,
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
import { useQwitch, useToastActions } from "../../context/QwitchContext";
import {
  API_PROVIDER_PRESETS,
  buildUpstreamEndpointPreview,
  getApiProviderPresetCategories,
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
import { Modal, ModalBody, ModalFooter, ModalHeader } from "../../components/ui/Modal";
import { getResolvedLocale, useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";

function ProtocolMicroBadge({ protocol }: { protocol: ApiProviderRecord["wireProtocol"] }) {
  const { dotClass, shortText } =
    protocol === "anthropic_messages"
      ? { dotClass: "bg-amber-500/80", shortText: "Anthropic" }
      : protocol === "openai_responses"
        ? { dotClass: "bg-indigo-500/80", shortText: "Responses" }
        : { dotClass: "bg-emerald-500/80", shortText: "OpenAI" };

  return (
    <span
      title={protocolShortLabel(protocol)}
      className="inline-flex items-center gap-1.5 text-[11px] font-medium text-zinc-400 dark:text-zinc-500"
    >
      <span className={`h-1.5 w-1.5 shrink-0 rounded-full ${dotClass}`} aria-hidden="true" />
      <span>{shortText}</span>
    </span>
  );
}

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
  const { showToast } = useToastActions();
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
  /** 删除厂商时是否连带清除该厂商的历史用量（默认否：账本与配置是两回事） */
  const [deleteWithUsage, setDeleteWithUsage] = useState(false);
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
  const [copiedEndpointId, setCopiedEndpointId] = useState<string | null>(null);
  const copyEndpointTimerRef = useRef<number | null>(null);
  useEffect(() => {
    return () => {
      if (copyEndpointTimerRef.current !== null) {
        window.clearTimeout(copyEndpointTimerRef.current);
        copyEndpointTimerRef.current = null;
      }
    };
  }, []);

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
            error: localizeBackendError(res.error ?? "") || t("api.toastConnectionFailed"),
          }),
          "warning"
        );
      }
    } catch (err) {
      setKeyTestResults((prev) => ({
        ...prev,
        [acc.id]: { ok: false, latencyMs: 0, error: String(err) },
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
              error: localizeBackendError(res.error ?? "") || t("api.toastConnectionFailed"),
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
            [acc.id]: { ok: false, latencyMs: 0, error: String(err) },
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
          className="space-y-2.5 rounded-panel border border-zinc-200/70 bg-white/70 p-4 dark:border-white/12 dark:bg-zinc-900/40"
        >
          <div className="skeleton h-4 w-44 rounded" />
          <div className="skeleton h-9 w-full rounded-inner" />
          <div className="skeleton h-9 w-4/5 rounded-inner" />
        </div>
      ) : apiProviders.length === 0 ? (
        <div className="qwt-dot-grid rounded-panel border border-zinc-200/70 bg-zinc-50/75 p-5 dark:border-white/[0.06] dark:bg-white/[0.02]">
          <div className="mb-4 flex items-center gap-3">
            {/* 品牌形态语言（错位互锁）落点 1/2：
                图腾的「深色圆核 + 翡翠 45° 楔形」原样用在凭据入口上，
                让「这里是本机保险箱」这件事在第一眼就被读到。 */}
            <span className="qwt-node h-10 w-10 shrink-0">
              <KeyRound className="h-4 w-4" aria-hidden="true" />
            </span>
            <div className="min-w-0">
              <h2 className="section-title">
                {t("api.emptyTitle")}
              </h2>
              <p className="hint-text">
                {t("api.emptySubtitle")}
              </p>
            </div>
          </div>
          <div className="mb-3 flex flex-wrap gap-1.5">
            <button
              type="button"
              onClick={() => setPresetCategory("all")}
              className={`chip chip-outline ${presetCategory === "all" ? "chip-active" : ""}`}
            >
              {t("api.filterAllCount", { count: API_PROVIDER_PRESETS.length })}
            </button>
            {getApiProviderPresetCategories(getResolvedLocale()).map((cat) => (
              <button
                key={cat.id}
                type="button"
                onClick={() => setPresetCategory(cat.id)}
                className={`chip chip-outline ${presetCategory === cat.id ? "chip-active" : ""}`}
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
                className="surface-card surface-interactive flex flex-col items-start gap-1.5 p-3 text-left active:scale-[0.99]"
              >
                <div className="flex w-full items-center gap-2">
                  <ApiProviderIcon
                    presetId={preset.id}
                    name={preset.name}
                    accentColor={preset.accentColor}
                    size="sm"
                  />
                  <span
                    title={preset.name}
                    className="min-w-0 flex-1 truncate text-body font-semibold text-zinc-900 dark:text-zinc-100"
                  >
                    {preset.name}
                  </span>
                </div>
                <span className="line-clamp-1 w-full text-label-xs text-zinc-500 dark:text-zinc-400">
                  {preset.tagline}
                </span>
                <div className="mt-auto flex w-full items-center pt-0.5">
                  <ProtocolMicroBadge protocol={preset.wireProtocol} />
                </div>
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
            <div className="border-b border-zinc-200/60 px-2.5 pb-2 pt-2.5 dark:border-white/[0.06]">
              <div className="mb-1.5 flex items-center justify-between gap-2 px-0.5">
                <span className="eyebrow">{t("api.providerDirectoryAria")}</span>
                <span className="text-label-xs tabular-nums text-zinc-500 dark:text-zinc-400">
                  {apiProviders.length}
                </span>
              </div>
              {(apiProviders.length > 8 || Boolean(providerSearch)) && (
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
                    className="field-input w-full py-1 pr-7 pl-8"
                  />
                  {providerSearch && (
                    <button
                      type="button"
                      onClick={() => setProviderSearch("")}
                      aria-label={t("common.clearSearch")}
                      className="absolute top-1/2 right-2 -translate-y-1/2 rounded p-1 text-zinc-400 transition hover:bg-zinc-900/[0.05] hover:text-zinc-700 active:bg-zinc-900/[0.09] dark:hover:bg-white/[0.07] dark:hover:text-zinc-200"
                    >
                      <X className="h-3 w-3" aria-hidden="true" />
                    </button>
                  )}
                </div>
              )}
            </div>

            <div className="min-h-0 max-h-56 flex-1 space-y-0.5 overflow-y-auto p-1.5 @xl:max-h-none">
              {directoryProviders.length === 0 ? (
                <div className="px-3 py-6 text-center">
                  <p className="text-label-xs text-zinc-500 dark:text-zinc-400">
                    {t("api.noMatch", { query: providerSearch.trim() })}
                  </p>
                  <button
                    type="button"
                    onClick={() => setProviderSearch("")}
                    className="btn btn-xs btn-ghost mt-2"
                  >
                    {t("common.clearSearch")}
                  </button>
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
                      title={item.name}
                      className={`relative w-full rounded-card px-2.5 py-2 text-left transition-colors active:bg-zinc-900/[0.06] dark:active:bg-white/[0.08] ${
                        isSelected
                          ? "qwt-rail-active bg-brand-500/[0.08] dark:bg-brand-400/[0.11]"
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
                          className={`min-w-0 flex-1 truncate text-body ${
                            isSelected
                              ? "font-semibold text-zinc-900 dark:text-zinc-50"
                              : "font-medium text-zinc-700 dark:text-zinc-200"
                          }`}
                        >
                          {item.name}
                        </span>
                        {(hasExpired || hasRisk || item.lastTestStatus === "ok") && (
                          <>
                            <span
                              aria-hidden="true"
                              className={`h-1.5 w-1.5 shrink-0 rounded-full ${
                                hasExpired
                                  ? "dot-danger"
                                  : hasRisk
                                    ? "dot-warn"
                                    : "dot-success"
                              }`}
                            />
                            {/* 状态不能只靠颜色表达：圆点旁补一份读屏可读的语义文本 */}
                            <span className="sr-only">
                              {hasExpired
                                ? t("api.keyExpired")
                                : hasRisk
                                  ? t("api.keyRouteError")
                                  : t("api.keyAvailable")}
                            </span>
                          </>
                        )}
                        <span
                          title={t("api.keyCountBadge", { count: itemKeys.length })}
                          className={`shrink-0 text-label-xs tabular-nums ${
                            isSelected
                              ? "font-semibold text-brand-700 dark:text-brand-300"
                              : "text-zinc-400 dark:text-zinc-500"
                          }`}
                        >
                          {itemKeys.length}
                        </span>
                      </div>
                      <div className="mt-1 flex items-center gap-1.5 pl-6 text-label-xs text-zinc-500 dark:text-zinc-400">
                        <ProtocolMicroBadge protocol={item.wireProtocol} />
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
                    <div className="flex min-w-0 items-start gap-3">
                      {/* 品牌形态语言（错位互锁）落点 2/2：
                          45° 错位切口只贴在这里的「厂商标记」上——
                          它对应图腾的错位尖角半体，语义是「这枚凭据与本地网关互锁」。
                          同一页面其余位置一律不加，避免退化成装饰纹理。 */}
                      <span className="qwt-cut-tr mt-0.5 inline-flex shrink-0">
                        <ApiProviderIcon
                          presetId={provider.presetId}
                          name={provider.name}
                          accentColor={provider.accentColor}
                          size="md"
                        />
                      </span>
                      <div className="min-w-0 space-y-1.5">
                        <div className="flex flex-wrap items-center gap-2">
                          <h2 className="section-title">{provider.name}</h2>
                          {!provider.enabled && (
                            <span className="badge badge-neutral">
                              {t("common.disabled")}
                            </span>
                          )}
                          {provider.lastTestStatus === "ok" && (
                            <span className="badge badge-success gap-1">
                              <CheckCircle2 className="h-3 w-3" aria-hidden="true" />
                              {provider.lastTestLatencyMs ?? 0} ms
                            </span>
                          )}
                          {provider.lastTestStatus === "failed" && (
                            <span
                              title={
                                provider.lastTestError
                                  ? localizeBackendError(provider.lastTestError)
                                  : undefined
                              }
                              className="badge badge-warn gap-1"
                            >
                              <ShieldAlert className="h-3 w-3" aria-hidden="true" />
                              {t("api.probeAnomaly")}
                            </span>
                          )}
                        </div>
                        <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-label-xs text-zinc-500 dark:text-zinc-400">
                          <span className="badge badge-neutral">
                            {protocolShortLabel(provider.wireProtocol)}
                          </span>
                          <span className="tabular-nums">
                            {t("api.keyCountBadge", { count: keys.length })}
                          </span>
                          <span
                            title={t("api.fieldFirstKeySecretPlaceholder")}
                            className="inline-flex items-center text-zinc-400 dark:text-zinc-500"
                          >
                            <Lock className="h-3 w-3" aria-hidden="true" />
                          </span>
                        </div>
                      </div>
                    </div>
                    <div className="flex min-w-0 max-w-full items-center gap-1.5 rounded-lg border border-zinc-200/80 bg-zinc-50/90 px-2.5 py-1 text-label-xs text-zinc-500 dark:border-white/[0.07] dark:bg-zinc-950/55 dark:text-zinc-400">
                      <span className="shrink-0 text-zinc-400 dark:text-zinc-500">{t("api.endpointLabel")}</span>
                      <span className="truncate font-mono text-zinc-700 dark:text-zinc-300">{endpointPreview}</span>
                      <button
                        type="button"
                        onClick={async () => {
                          try {
                            await navigator.clipboard?.writeText(endpointPreview);
                          } catch {
                            return;
                          }
                          setCopiedEndpointId(provider.id);
                          if (copyEndpointTimerRef.current !== null) {
                            window.clearTimeout(copyEndpointTimerRef.current);
                          }
                          copyEndpointTimerRef.current = window.setTimeout(() => {
                            copyEndpointTimerRef.current = null;
                            setCopiedEndpointId((prev) => (prev === provider.id ? null : prev));
                          }, 1500);
                        }}
                        title={copiedEndpointId === provider.id ? t("common.copied") : t("common.copy")}
                        aria-label={t("api.endpointLabel")}
                        className="ml-0.5 shrink-0 rounded p-0.5 text-zinc-400 transition hover:bg-zinc-200/70 hover:text-zinc-700 dark:hover:bg-zinc-800 dark:hover:text-zinc-200"
                      >
                        {copiedEndpointId === provider.id ? (
                          <Check className="qwt-check-pop h-3 w-3 text-emerald-500" aria-hidden="true" />
                        ) : (
                          <Copy className="h-3 w-3" aria-hidden="true" />
                        )}
                      </button>
                    </div>
                  </div>

                  {/* 操作层级：主操作（添加 Key）唯一，其余降级为次级 / 幽灵，
                      破坏性操作退到最右并只保留图标。 */}
                  <div className="mt-3 flex flex-wrap items-center gap-1.5">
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
                      className="btn btn-xs btn-ghost gap-1"
                    >
                      <Power className="h-3 w-3" aria-hidden="true" />
                      {provider.enabled ? t("api.disableAction") : t("api.enableAction")}
                    </button>
                    <span className="flex-1" />
                    <button
                      type="button"
                      onClick={() => setDeleteTarget(provider)}
                      title={t("api.deleteProvider")}
                      aria-label={t("api.deleteProvider")}
                      className="btn btn-icon btn-ghost text-rose-600 hover:bg-rose-500/10 dark:text-rose-400"
                    >
                      <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                    </button>
                  </div>

                {/* 多 Key 列表 */}
                <div className="mt-3 space-y-1.5 border-t border-zinc-100 pt-3 dark:border-white/[0.06]">
                  {keys.length === 0 ? (
                    <div className="empty-state rounded-card border border-dashed border-zinc-200/90 bg-zinc-50/60 dark:border-white/[0.08] dark:bg-white/[0.02]">
                      <span className="empty-state-icon">
                        <KeyRound className="h-4 w-4" aria-hidden="true" />
                      </span>
                      <p className="empty-state-desc">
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
                      const keyTestError = keyTest?.error
                        ? localizeBackendError(keyTest.error)
                        : undefined;
                      const isKeyTesting = testingKeyId === acc.id;
                      const keyEdgeClass =
                        acc.status === "expired"
                          ? "border-l-rose-500/75 dark:border-l-rose-400/75"
                          : acc.status === "risk_paused" || (keyTest && !keyTest.ok)
                            ? "border-l-amber-500/75 dark:border-l-amber-400/75"
                            : keyTest?.ok
                              ? "border-l-emerald-500/70 dark:border-l-emerald-400/70"
                              : "border-l-zinc-300/70 dark:border-l-zinc-700";
                      return (
                      <div
                        key={acc.id}
                        className={`flex flex-wrap items-center justify-between gap-2 rounded-card border-l-2 bg-zinc-50/90 px-3 py-2 transition-colors hover:bg-zinc-100/70 dark:bg-white/[0.03] dark:hover:bg-white/[0.045] ${keyEdgeClass}`}
                      >
                        <div className="flex min-w-0 items-center gap-2.5">
                          <KeyRound className="h-3.5 w-3.5 shrink-0 text-zinc-400" aria-hidden="true" />
                          <span className="truncate text-body font-medium text-zinc-800 dark:text-zinc-100">
                            {acc.label}
                          </span>
                          <span className="shrink-0 rounded-md border border-zinc-200/70 bg-white/80 px-1.5 py-0.5 font-mono text-label-xs text-zinc-500 dark:border-white/[0.07] dark:bg-zinc-900/60 dark:text-zinc-400">
                            {acc.uidMasked}
                          </span>
                          {acc.status === "disabled" ? (
                            <span className="badge badge-neutral">{t("common.disabled")}</span>
                          ) : acc.status === "expired" ? (
                            <span
                              title={keyTestError}
                              className="badge badge-danger"
                            >
                              {t("api.keyExpired")}
                            </span>
                          ) : acc.status === "risk_paused" ? (
                            <span
                              title={keyTestError}
                              className="badge badge-warn"
                            >
                              {t("api.keyRouteError")}
                            </span>
                          ) : keyTest?.ok ? (
                            <span className="badge badge-success">
                              {t("api.keyAvailable")} · {keyTest.latencyMs} ms
                            </span>
                          ) : keyTest && !keyTest.ok ? (
                            <span
                              title={[
                                keyTestError,
                                keyTest.credentialRejected === false
                                  ? t("api.transientFailureHint")
                                  : undefined,
                              ]
                                .filter(Boolean)
                                .join("\n")}
                              className="badge badge-warn"
                            >
                              {keyTest.credentialRejected === false
                                ? t("api.keyTestFailedTransient")
                                : t("api.keyRouteError")}
                            </span>
                          ) : (
                            <span className="badge badge-neutral">{t("api.keyPending")}</span>
                          )}
                        </div>
                        {/* 行内操作：测速是唯一带文字的主动作，
                            编辑 / 移除降级为图标按钮（附 aria-label），破坏性操作最右。 */}
                        <div className="flex shrink-0 items-center gap-1">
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
                            title={t("api.editReplaceKey")}
                            aria-label={t("api.editReplaceKey")}
                            className="btn btn-icon btn-ghost"
                          >
                            <Pencil className="h-3.5 w-3.5" aria-hidden="true" />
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
                            title={t("api.removeKey")}
                            aria-label={t("api.removeKey")}
                            className="btn btn-icon btn-ghost text-rose-600 hover:bg-rose-500/10 dark:text-rose-400"
                          >
                            <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                          </button>
                        </div>
                      </div>
                      );
                    })
                  )}
                </div>

                {/* 自定义/维护的模型清单 */}
                <div className="mt-3 rounded-card border border-zinc-200/70 bg-zinc-50/55 p-3 dark:border-white/[0.06] dark:bg-white/[0.02]">
                  <div className="mb-2 flex items-center justify-between gap-2">
                    <div className="flex items-center gap-1.5 text-meta font-medium text-zinc-700 dark:text-zinc-200">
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
                          className="inline-flex items-center gap-1 rounded-inner border border-zinc-200/80 bg-zinc-50 px-2 py-0.5 font-mono text-label-xs text-zinc-700 dark:border-white/[0.08] dark:bg-zinc-900 dark:text-zinc-200"
                        >
                          {m.id}
                          <button
                            type="button"
                            aria-label={`${t("common.delete")} ${m.id}`}
                            onClick={() => handleRemoveManualModel(provider, m.id)}
                            className="-mr-0.5 ml-0.5 rounded p-0.5 text-zinc-400 transition hover:bg-rose-500/10 hover:text-rose-500 active:bg-rose-500/20"
                          >
                            <X className="h-3 w-3" aria-hidden="true" />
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
                        className="field-input min-w-[240px] flex-1 font-mono text-meta"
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
          <form onSubmit={handleSubmitKeyModal} className="flex min-h-0 flex-1 flex-col">
            <ModalHeader
              id="api-key-modal-title"
              title={
                keyModal.mode === "add"
                  ? `${t("api.addKeyBtn")} · ${keyModal.provider.name}`
                  : `${t("common.edit")} · ${keyModal.account?.label}`
              }
              icon={<KeyRound className="h-4 w-4" aria-hidden="true" />}
              iconTone="brand"
              onClose={() => setKeyModal(null)}
              closeDisabled={keySaving}
              closeLabel={t("common.close")}
            />
            <ModalBody className="space-y-3">
              <div>
                <label
                  htmlFor="qwitch-api-key-alias"
                  className="mb-1 block text-meta font-medium text-zinc-700 dark:text-zinc-200"
                >
                  {t("card.aliasBadge")}
                </label>
                <input
                  id="qwitch-api-key-alias"
                  type="text"
                  value={keyLabel}
                  onChange={(e) => setKeyLabel(e.target.value)}
                  placeholder={t("api.keyAliasPlaceholder")}
                  className="field-input w-full"
                />
              </div>
              <div>
                <label
                  htmlFor="qwitch-api-key-secret"
                  className="mb-1 block text-meta font-medium text-zinc-700 dark:text-zinc-200"
                >
                  API Key
                </label>
                {keyModal.mode === "add" ? (
                  <>
                    <textarea
                      id="qwitch-api-key-secret"
                      rows={3}
                      value={keySecret}
                      onChange={(e) => setKeySecret(e.target.value)}
                      placeholder={t("api.multiKeyPlaceholder")}
                      autoComplete="off"
                      aria-describedby="qwitch-api-key-secret-hint"
                      className="field-input w-full font-mono text-meta"
                    />
                    <p
                      id="qwitch-api-key-secret-hint"
                      className="mt-1 text-label-xs text-zinc-500 dark:text-zinc-400"
                    >
                      {t("api.multiKeyHint")}
                    </p>
                  </>
                ) : (
                  <div className="relative">
                    <input
                      id="qwitch-api-key-secret"
                      type={showKeySecret ? "text" : "password"}
                      value={keySecret}
                      onChange={(e) => setKeySecret(e.target.value)}
                      placeholder={t("api.keySecretPlaceholder")}
                      autoComplete="off"
                      className="field-input w-full pr-8 font-mono text-meta"
                    />
                    <button
                      type="button"
                      onClick={() => setShowKeySecret((v) => !v)}
                      aria-label={
                        showKeySecret ? t("api.hideKeyAria") : t("api.showKeyAria")
                      }
                      aria-pressed={showKeySecret}
                      className="absolute top-1/2 right-2 -translate-y-1/2 rounded p-1 text-zinc-400 transition hover:bg-zinc-200/70 hover:text-zinc-700 active:bg-zinc-300/70 dark:hover:bg-zinc-700 dark:hover:text-zinc-200 dark:active:bg-zinc-600"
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
            </ModalBody>
            <ModalFooter>
              <button
                type="button"
                disabled={keySaving}
                onClick={() => setKeyModal(null)}
                className="btn btn-md btn-secondary"
              >
                {t("common.cancel")}
              </button>
              <button type="submit" disabled={keySaving} className="btn btn-md btn-primary">
                {keySaving
                  ? t("common.saving")
                  : keyModal.mode === "add"
                    ? t("api.confirmAddKey")
                    : t("common.save")}
              </button>
            </ModalFooter>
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
        extra={
          <label className="flex items-start gap-2 rounded-card border border-zinc-200 px-2.5 py-2 text-xs text-zinc-700 dark:border-zinc-700 dark:text-zinc-300">
            <input
              type="checkbox"
              checked={deleteWithUsage}
              onChange={(e) => setDeleteWithUsage(e.target.checked)}
              className="mt-0.5 h-3.5 w-3.5 shrink-0"
            />
            <span>
              {t("api.deleteProviderPurgeUsage")}
              <span className="mt-0.5 block text-[11px] text-zinc-500 dark:text-zinc-400">
                {t("api.deleteProviderPurgeUsageHint")}
              </span>
            </span>
          </label>
        }
        onCancel={() => {
          setDeleteTarget(null);
          setDeleteWithUsage(false);
        }}
        onConfirm={() => {
          if (deleteTarget) {
            const id = deleteTarget.id;
            const purgeUsage = deleteWithUsage;
            setDeleteTarget(null);
            setDeleteWithUsage(false);
            void deleteApiProvider(id, purgeUsage).then((ok) => {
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
