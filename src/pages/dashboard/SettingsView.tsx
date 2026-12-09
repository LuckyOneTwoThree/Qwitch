import { useEffect, useMemo, useRef, useState } from "react";
import {
  RefreshCw,
  ShieldCheck,
  Puzzle,
  FolderSearch,
  Save,
  Archive,
  AppWindow,
  Timer,
  Network,
  Loader2,
  CheckCircle2,
  XCircle,
  AlertTriangle,
  Info,
  Download,
  Upload,
} from "lucide-react";
import { ExportBackupModal } from "../../components/backup/ExportBackupModal";
import { ImportBackupModal } from "../../components/backup/ImportBackupModal";
import { PluginCenterCard } from "../../components/plugins/PluginCenterCard";
import { SegmentedControl } from "../../components/ui/SegmentedControl";
import { useSlidingIndicator } from "../../components/ui/useSlidingIndicator";
import { useRovingTablist } from "../../components/ui/useRovingTablist";
import { useI18n, type LocalePreference } from "../../i18n";

export type SettingsTabId = "general" | "automation" | "clients" | "plugins" | "about";
type SavingSectionKey = "jitter" | "logs" | "paths" | "plugins" | null;

function parsePortInput(raw: string): number | null {
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const parsed = Number(trimmed);
  if (!Number.isSafeInteger(parsed) || parsed < 1024 || parsed > 65535) return null;
  return parsed;
}

const SETTINGS_TAB_IDS: ReadonlyArray<SettingsTabId> = [
  "general",
  "automation",
  "clients",
  "plugins",
  "about",
];
import { useFeedback, useQwitch } from "../../context/QwitchContext";
import { UpdateCard } from "../../components/UpdateCard";
import { ConfirmDialog } from "../../components/ui/ConfirmDialog";
import { usePoolPrototype } from "../../context/usePoolPrototypeStore";
import { ToolBrandIcon } from "../../components/ToolBrandIcon";
import { resolveRunningState } from "../../domain/clientStatus";
import { usePluginCatalog } from "../../domain/pluginCatalog";
import { getToolBrandMeta, getVisibleTools } from "../../domain/toolRegistry";
import type { Dispatch, SetStateAction } from "react";
import type { ExternalAdapterInfo } from "../../types/qwitch";
import type { ConfirmLogAction } from "./types";
import { localizeBackendError } from "../../i18n/backendErrors";

/**
 * 用平台语种规则拼接名称列表：中文得到「A、B和C」，英文得到「A, B, & C」。
 * 硬编码 `join("、")` 会把中文顿号带进英文句子；ListFormat 不可用时退化为逗号。
 */
function formatNameList(names: string[], locale: string): string {
  try {
    return new Intl.ListFormat(locale, { style: "short", type: "conjunction" }).format(names);
  } catch {
    return names.join(", ");
  }
}

function SettingToggleRow({
  id,
  label,
  description,
  checked,
  onChange,
}: {
  id: string;
  label: string;
  description: string;
  checked: boolean;
  onChange: (next: boolean) => void;
}) {
  return (
    <div className="flex items-start justify-between gap-4 py-3 first:pt-1 last:pb-1">
      <label htmlFor={id} className="min-w-0 flex-1 cursor-pointer">
        <div className="card-title">{label}</div>
        <p className="mt-0.5 hint-text leading-snug">
          {description}
        </p>
      </label>
      <button
        id={id}
        type="button"
        role="switch"
        aria-checked={checked}
        onClick={() => onChange(!checked)}
        className={`group relative mt-0.5 inline-flex h-5 w-9 shrink-0 cursor-pointer items-center rounded-full transition-colors duration-200 ${
          checked
            ? "bg-brand-700 dark:bg-brand-400"
            : "bg-zinc-300 dark:bg-zinc-700"
        }`}
      >
        <span
          className={`inline-block h-4 w-4 transform rounded-full shadow-xs transition-[transform,width] duration-200 ease-[var(--ease-spring)] group-active:w-[18px] ${
            checked
              ? "translate-x-4 group-active:translate-x-[14px] bg-white dark:bg-zinc-900"
              : "translate-x-0.5 bg-white dark:bg-zinc-200"
          }`}
        />
      </button>
    </div>
  );
}

export interface SettingsViewProps {
  autoStartDescription: string;
  externalPlugins: ExternalAdapterInfo[];
  trustedDraft: string[];
  setTrustedDraft: Dispatch<SetStateAction<string[]>>;
  pathDrafts: Record<string, string>;
  setPathDrafts: Dispatch<SetStateAction<Record<string, string>>>;
  setPathDraftsDirty: Dispatch<SetStateAction<boolean>>;
  reloadExternalPlugins: () => Promise<void>;
  setConfirmLogAction: Dispatch<SetStateAction<ConfirmLogAction | null>>;
  initialTab?: SettingsTabId;
  onInitialTabConsumed?: () => void;
  onOpenOnboarding?: () => void;
}

export function SettingsView({
  autoStartDescription,
  externalPlugins,
  trustedDraft,
  setTrustedDraft,
  pathDrafts,
  setPathDrafts,
  setPathDraftsDirty,
  reloadExternalPlugins,
  setConfirmLogAction,
  initialTab,
  onInitialTabConsumed,
  onOpenOnboarding,
}: SettingsViewProps) {
  const {
    adapters,
    appSettings,
    clientStatuses,
    isTauriRuntime,
    jitterRangeMs,
    setJitterRangeMs,
    logRetention,
    setLogRetention,
    refreshClientStatuses,
    saveAppSettings,
  } = useQwitch();
  const { showToast } = useFeedback();
  const { t, resolvedLocale } = useI18n();
  const [activeTab, setActiveTab] = useState<SettingsTabId>(initialTab ?? "general");
  const [exportBackupOpen, setExportBackupOpen] = useState(false);
  const [importBackupOpen, setImportBackupOpen] = useState(false);
  const tabListRef = useRef<HTMLDivElement | null>(null);
  const tabIndicator = useSlidingIndicator(tabListRef, activeTab, resolvedLocale);

  useEffect(() => {
    if (initialTab) {
      setActiveTab(initialTab);
      onInitialTabConsumed?.();
    }
  }, [initialTab, onInitialTabConsumed]);
  const {
    gateway,
    agentBindings,
    updateGatewayPort,
    checkGatewayPort,
    restartRunningDesktopAgents,
  } = usePoolPrototype();
  const [portInput, setPortInput] = useState(String(gateway.port));
  const [portChecking, setPortChecking] = useState(false);
  const [portApplying, setPortApplying] = useState(false);
  const [portCheck, setPortCheck] = useState<{
    available: boolean;
    inUseBySelf: boolean;
    message: string;
  } | null>(null);
  const [clientRefreshing, setClientRefreshing] = useState(false);
  const [savingKey, setSavingKey] = useState<SavingSectionKey>(null);
  const [restartConfirmOpen, setRestartConfirmOpen] = useState(false);
  const [pendingRestartAgents, setPendingRestartAgents] = useState<string[]>([]);
  const jitterDirty =
    jitterRangeMs[0] !== (appSettings.jitterMinMs ?? 1200) ||
    jitterRangeMs[1] !== (appSettings.jitterMaxMs ?? 3500);
  const logsDirty =
    logRetention.archiveAfterDays !== (appSettings.logArchiveAfterDays ?? 30) ||
    logRetention.maxActiveCount !== (appSettings.logMaxActiveCount ?? 2000);
  const runningDesktopAgents = useMemo(
    () =>
      agentBindings.filter((b) => b.requiresRestartOnGatewayChange === true && b.running),
    [agentBindings]
  );
  const portBusy = portChecking || portApplying;
  const runPortCheck = async () => {
    if (portBusy) return;
    const p = parsePortInput(portInput);
    if (p === null) {
      setPortCheck({
        available: false,
        inUseBySelf: false,
        message: t("settings.portRange"),
      });
      return;
    }
    setPortChecking(true);
    try {
      setPortCheck(await checkGatewayPort(p));
    } catch (err) {
      setPortCheck({
        available: false,
        inUseBySelf: false,
        message: localizeBackendError(err instanceof Error ? err.message : String(err)),
      });
    } finally {
      setPortChecking(false);
    }
  };
  const runPortApply = async () => {
    if (portBusy) return;
    const p = parsePortInput(portInput);
    if (p === null) {
      setPortCheck({
        available: false,
        inUseBySelf: false,
        message: t("settings.portRange"),
      });
      return;
    }
    setPortApplying(true);
    try {
      const res = await updateGatewayPort(p);
      if (res.ok) {
        const names =
          res.runningDesktopAgentNames ?? runningDesktopAgents.map((b) => b.name);
        if (names.length > 0) {
          setPendingRestartAgents(names);
          setRestartConfirmOpen(true);
        } else {
          showToast(t("settings.portUpdatedNoAgents"), "info");
        }
      } else {
        setPortCheck({
          available: false,
          inUseBySelf: false,
          message: res.message ?? t("settings.portUpdateFailed"),
        });
      }
    } catch (err) {
      setPortCheck({
        available: false,
        inUseBySelf: false,
        message: localizeBackendError(err instanceof Error ? err.message : String(err)),
      });
    } finally {
      setPortApplying(false);
    }
  };
  useEffect(() => {
    setPortInput(String(gateway.port));
  }, [gateway.port]);
  const pluginCatalog = usePluginCatalog();
  const orderedAdapters = useMemo(() => {
    void pluginCatalog;
    if (adapters.length === 0) return [];
    const byId = new Map(adapters.map((ad) => [ad.id, ad] as const));
    return getVisibleTools(adapters)
      .map((entry) => byId.get(entry.id))
      .filter((ad): ad is NonNullable<typeof ad> => Boolean(ad));
  }, [adapters, pluginCatalog]);
  const runningClientsCount = useMemo(
    () =>
      orderedAdapters.filter(
        (ad) => ad.capabilities.supportsClientSwitch && clientStatuses[ad.id]?.isRunning
      ).length,
    [orderedAdapters, clientStatuses]
  );

  const settingsTabs = useMemo(
    () =>
      SETTINGS_TAB_IDS.map((id) => ({
        id,
        label: t(`settings.tab.${id}`),
        desc: t(`settings.tab.${id}Desc`),
      })),
    [t]
  );

  // 与 Agent 页共用同一套 roving tabindex 行为，避免两处实现分叉。
  const settingsRoving = useRovingTablist(
    SETTINGS_TAB_IDS,
    activeTab,
    setActiveTab as (id: string) => void,
    tabListRef
  );

  return (
    // 限宽居中：宽屏下标签与右侧控件原本相距 1100px+，视线要横跨整个窗口才能配对。
    // 880px 是「标签 + 说明 + 控件」三者在一次注视内可读的上限。
    <div data-view-root className="mx-auto w-full max-w-[880px] space-y-4">
      <nav
        aria-label={t("settings.navAria")}
        className="surface-card flex flex-wrap items-center justify-between gap-2 p-1.5"
      >
        <div
          ref={tabListRef}
          role="tablist"
          aria-label={t("settings.tablistAria")}
          onKeyDown={settingsRoving.onKeyDown}
          className="relative flex flex-wrap items-center gap-1"
        >
          {tabIndicator.ready && (
            <span
              aria-hidden="true"
              style={{
                transform: `translateX(${tabIndicator.left}px)`,
                width: tabIndicator.width,
              }}
              className="pointer-events-none absolute top-0 bottom-0 left-0 rounded-inner bg-zinc-900/[0.065] shadow-2xs transition-[transform,width] duration-200 ease-[var(--ease-soft)] dark:bg-white/[0.11]"
            />
          )}
          {settingsTabs.map((tab) => {
            const selected = activeTab === tab.id;
            return (
              <button
                key={tab.id}
                type="button"
                role="tab"
                id={`settings-tab-${tab.id}`}
                data-tab-key={tab.id}
                aria-selected={selected}
                tabIndex={settingsRoving.tabIndexFor(tab.id)}
                onClick={() => setActiveTab(tab.id)}
                className={`relative z-[1] inline-flex items-center gap-1.5 rounded-control px-3 py-1.5 text-xs font-medium transition-colors ${
                  selected
                    ? "font-semibold text-zinc-950 dark:text-zinc-50"
                    : "text-zinc-500 hover:text-zinc-900 dark:text-zinc-400 dark:hover:text-zinc-100"
                }`}
              >
                <span>{tab.label}</span>
                {tab.id === "clients" && runningClientsCount > 0 && (
                  <span className="dot-success h-1.5 w-1.5 rounded-full" aria-hidden="true" />
                )}
              </button>
            );
          })}
        </div>
        <span className="hidden px-2 text-label-xs text-zinc-500 @xl:inline dark:text-zinc-400">
          {settingsTabs.find((tab) => tab.id === activeTab)?.desc}
        </span>
      </nav>

      {activeTab === "general" && (
        <div
          role="tabpanel"
          id="settings-panel-general"
          aria-labelledby="settings-tab-general"
        >
        <div className="surface-card p-5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2 section-title">
              <AppWindow className="h-4 w-4 text-sky-500" aria-hidden="true" />
              {t("settings.general.title")}
            </div>
            <span className="text-label-xs text-zinc-400 dark:text-zinc-500">{t("common.instantEffect")}</span>
          </div>
          <p className="mt-1 hint-text">
            {t("settings.general.desc")}
          </p>

          <div className="mt-3 divide-y divide-zinc-900/[0.05] dark:divide-white/[0.06]">
            <div className="py-3 first:pt-1">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div>
                  <div className="card-title">
                    {t("settings.general.themeTitle")}
                  </div>
                  <p className="mt-0.5 hint-text">
                    {t("settings.general.themeDesc")}
                  </p>
                </div>
                <SegmentedControl
                  options={[
                    { value: "system", label: t("settings.general.themeSystem") },
                    { value: "light", label: t("settings.general.themeLight") },
                    { value: "dark", label: t("settings.general.themeDark") },
                  ]}
                  value={appSettings.theme}
                  onChange={(value) =>
                    void saveAppSettings(
                      { theme: value as "system" | "light" | "dark" },
                      true
                    )
                  }
                  ariaLabel={t("settings.general.themeTitle")}
                />
              </div>
            </div>
            <div className="py-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div>
                  <div className="card-title">
                    {t("settings.general.languageTitle")}
                  </div>
                  <p className="mt-0.5 hint-text">
                    {t("settings.general.languageDesc")}
                  </p>
                </div>
                <SegmentedControl
                  options={[
                    { value: "system", label: t("settings.general.languageSystem") },
                    { value: "zh-CN", label: t("settings.general.languageZhCN") },
                    { value: "zh-TW", label: t("settings.general.languageZhTW") },
                    { value: "en", label: t("settings.general.languageEn") },
                  ]}
                  value={appSettings.locale ?? "system"}
                  onChange={(value) =>
                    void saveAppSettings({ locale: value as LocalePreference }, true)
                  }
                  ariaLabel={t("settings.general.languageTitle")}
                />
              </div>
            </div>
            <SettingToggleRow
              id="qwitch-close-to-tray"
              label={t("settings.general.closeToTrayLabel")}
              description={t("settings.general.closeToTrayDesc")}
              checked={appSettings.closeToTray !== false}
              onChange={(next) => void saveAppSettings({ closeToTray: next })}
            />
            <SettingToggleRow
              id="qwitch-launch-at-login"
              label={t("settings.general.launchAtLoginLabel")}
              description={autoStartDescription}
              checked={Boolean(appSettings.launchAtLogin)}
              onChange={(next) => void saveAppSettings({ launchAtLogin: next })}
            />
            {appSettings.launchAtLogin && appSettings.launchAtLoginWarning && (
              <div
                role="status"
                className="flex items-start gap-2 rounded-card border border-amber-500/30 tone-warn px-3.5 py-2.5 text-xs"
              >
                <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span>{appSettings.launchAtLoginWarning}</span>
              </div>
            )}
            <SettingToggleRow
              id="qwitch-start-minimized"
              label={t("settings.general.startMinimizedLabel")}
              description={t("settings.general.startMinimizedDesc")}
              checked={Boolean(appSettings.startMinimized)}
              onChange={(next) => void saveAppSettings({ startMinimized: next })}
            />
          </div>
        </div>

        <div className="surface-card mt-4 p-5">
          <div className="flex flex-wrap items-start justify-between gap-4">
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-2 section-title">
                <ShieldCheck className="h-4 w-4 text-indigo-500" aria-hidden="true" />
                {t("backup.cardTitle")}
              </div>
              <p className="mt-1 hint-text leading-relaxed">
                {t("backup.cardDesc")}
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                disabled={!isTauriRuntime}
                onClick={() => setExportBackupOpen(true)}
                className="btn btn-sm btn-secondary inline-flex items-center gap-1.5"
              >
                <Download className="h-3.5 w-3.5" aria-hidden="true" />
                {t("backup.exportBtn")}
              </button>
              <button
                type="button"
                disabled={!isTauriRuntime}
                onClick={() => setImportBackupOpen(true)}
                className="btn btn-sm btn-primary inline-flex items-center gap-1.5"
              >
                <Upload className="h-3.5 w-3.5" aria-hidden="true" />
                {t("backup.importBtn")}
              </button>
            </div>
          </div>
        </div>

        <ExportBackupModal
          open={exportBackupOpen}
          onClose={() => setExportBackupOpen(false)}
          onSuccess={(res) => {
            showToast(
              t("backup.exportSuccess", {
                path: res.filePath,
                accounts: res.accountsCount,
                pools: res.poolsCount,
              }),
              "success"
            );
          }}
        />
        <ImportBackupModal
          open={importBackupOpen}
          onClose={() => setImportBackupOpen(false)}
          onSuccess={(res) => {
            showToast(
              t("backup.importDoneSummary", {
                imported: res.importedAccounts,
                overwritten: res.overwrittenAccounts,
                skipped: res.skippedAccounts,
                api: res.importedApiProviders,
                pools: res.importedPools,
              }),
              "success"
            );
          }}
        />
        </div>
      )}

      {activeTab === "automation" && (
        <div
          role="tabpanel"
          id="settings-panel-automation"
          aria-labelledby="settings-tab-automation"
        >
        <div className="grid grid-cols-1 gap-4 @lg:grid-cols-2">
          <div className="surface-card p-5 @lg:col-span-2">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2 section-title">
                <Timer className="h-4 w-4 text-indigo-500" aria-hidden="true" />
                {t("settings.auto.title")}
              </div>
              <span className="text-label-xs text-zinc-400 dark:text-zinc-500">{t("common.instantEffect")}</span>
            </div>
            <p className="mt-1 hint-text">
              {t("settings.auto.desc")}
            </p>

            <div className="mt-3 divide-y divide-zinc-900/[0.05] dark:divide-white/[0.06]">
              <SettingToggleRow
                id="qwitch-auto-refresh-startup"
                label={t("settings.auto.refreshStartupLabel")}
                description={t("settings.auto.refreshStartupDesc")}
                checked={Boolean(appSettings.autoRefreshOnStartup)}
                onChange={(next) => void saveAppSettings({ autoRefreshOnStartup: next })}
              />
              <SettingToggleRow
                id="qwitch-auto-claim-daily"
                label={t("settings.auto.claimDailyLabel")}
                description={t("settings.auto.claimDailyDesc")}
                checked={Boolean(appSettings.autoClaimDaily)}
                onChange={(next) => {
                  if (next) {
                    setConfirmLogAction({
                      label: t("settings.auto.claimConfirmTitle"),
                      detail: t("settings.auto.claimConfirmDetail"),
                      danger: true,
                      run: async () => {
                        await saveAppSettings({ autoClaimDaily: true });
                      },
                    });
                  } else {
                    void saveAppSettings({ autoClaimDaily: false });
                  }
                }}
              />

              <div className="rounded-card border border-zinc-100 bg-zinc-50/70 px-3 py-2.5 dark:border-zinc-800 dark:bg-zinc-800/40">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div>
                    <div className="card-title">
                      {t("settings.auto.intervalTitle")}
                    </div>
                    <p className="mt-0.5 text-xs text-zinc-600 dark:text-zinc-400">
                      {t("settings.auto.intervalDesc")}
                    </p>
                  </div>
                  <div className="flex flex-wrap items-center gap-1">
                    {[
                      { label: t("settings.auto.intervalOff"), value: 0 },
                      { label: t("settings.auto.intervalMinutes", { minutes: 15 }), value: 15 },
                      { label: t("settings.auto.intervalMinutes", { minutes: 30 }), value: 30 },
                      { label: t("settings.auto.intervalMinutes", { minutes: 60 }), value: 60 },
                      { label: t("settings.auto.intervalMinutes", { minutes: 120 }), value: 120 },
                    ].map((opt) => {
                      const current = appSettings.autoRefreshIntervalMinutes ?? 0;
                      const selected = current === opt.value;
                      return (
                        <button
                          key={opt.value}
                          type="button"
                          aria-pressed={selected}
                          onClick={() =>
                            void saveAppSettings({
                              autoRefreshIntervalMinutes: opt.value,
                            })
                          }
                          className={`chip ${
                            selected ? "chip-active" : ""
                          }`}
                        >
                          {opt.label}
                        </button>
                      );
                    })}
                  </div>
                </div>
              </div>
            </div>
          </div>

          <div className="surface-card p-5">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2 section-title">
                <ShieldCheck className="h-4 w-4 text-emerald-500" aria-hidden="true" />
                {t("settings.auto.jitterTitle")}
                {jitterDirty && (
                  <span className="badge badge-warn">
                    {t("common.unsaved")}
                  </span>
                )}
              </div>
              <button
                type="button"
                disabled={savingKey === "jitter"}
                aria-busy={savingKey === "jitter"}
                onClick={async () => {
                  setSavingKey("jitter");
                  try {
                    await saveAppSettings({
                      jitterMinMs: jitterRangeMs[0],
                      jitterMaxMs: jitterRangeMs[1],
                    });
                  } finally {
                    setSavingKey(null);
                  }
                }}
                className="btn btn-xs btn-primary shrink-0 gap-1 whitespace-nowrap disabled:cursor-not-allowed disabled:opacity-60"
              >
                {savingKey === "jitter" ? (
                  <Loader2 className="h-3 w-3 shrink-0 animate-spin" aria-hidden="true" />
                ) : (
                  <Save className="h-3 w-3 shrink-0" aria-hidden="true" />
                )}
                {savingKey === "jitter" ? t("common.saving") : t("settings.auto.saveConfig")}
              </button>
            </div>
            <p className="mt-1 text-xs text-zinc-600 dark:text-zinc-400">
              {t("settings.auto.jitterDesc")}
            </p>
            <div className="mt-4 grid grid-cols-1 gap-3 @sm:grid-cols-2">
              <div>
                <label
                  htmlFor="qwitch-jitter-min"
                  className="mb-1 block text-xs text-zinc-600 dark:text-zinc-400"
                >
                  {t("settings.auto.jitterMin")}
                </label>
                <input
                  id="qwitch-jitter-min"
                  type="number"
                  min={500}
                  max={60000}
                  value={jitterRangeMs[0]}
                  onChange={(e) => {
                    const parsed = Number(e.target.value);
                    const next = Number.isFinite(parsed)
                      ? Math.min(60000, Math.max(0, Math.floor(parsed)))
                      : 0;
                    setJitterRangeMs([next, jitterRangeMs[1]]);
                  }}
                  className="field-input w-full"
                />
              </div>
              <div>
                <label
                  htmlFor="qwitch-jitter-max"
                  className="mb-1 block text-xs text-zinc-600 dark:text-zinc-400"
                >
                  {t("settings.auto.jitterMax")}
                </label>
                <input
                  id="qwitch-jitter-max"
                  type="number"
                  min={500}
                  max={60000}
                  value={jitterRangeMs[1]}
                  onChange={(e) => {
                    const parsed = Number(e.target.value);
                    const next = Number.isFinite(parsed)
                      ? Math.min(60000, Math.max(0, Math.floor(parsed)))
                      : 0;
                    setJitterRangeMs([jitterRangeMs[0], next]);
                  }}
                  className="field-input w-full"
                />
              </div>
            </div>
            {(jitterRangeMs[0] < 500 || jitterRangeMs[0] > jitterRangeMs[1]) && (
              <p className="mt-2 text-label-xs text-amber-700 dark:text-amber-300">
                {t("settings.auto.jitterClampWarn")}
              </p>
            )}
          </div>

          <div className="surface-card p-5">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2 section-title">
                <Archive className="h-4 w-4 text-amber-500" aria-hidden="true" />
                {t("settings.auto.logsTitle")}
                {logsDirty && (
                  <span className="badge badge-warn">
                    {t("common.unsaved")}
                  </span>
                )}
              </div>
              <button
                type="button"
                disabled={savingKey === "logs"}
                aria-busy={savingKey === "logs"}
                onClick={async () => {
                  setSavingKey("logs");
                  try {
                    await saveAppSettings({
                      logArchiveAfterDays: Math.min(
                        3650,
                        Math.max(0, Math.floor(logRetention.archiveAfterDays))
                      ),
                      logMaxActiveCount: Math.min(
                        100000,
                        Math.max(0, Math.floor(logRetention.maxActiveCount))
                      ),
                    });
                  } finally {
                    setSavingKey(null);
                  }
                }}
                className="btn btn-xs btn-primary shrink-0 gap-1 whitespace-nowrap disabled:cursor-not-allowed disabled:opacity-60"
              >
                {savingKey === "logs" ? (
                  <Loader2 className="h-3 w-3 shrink-0 animate-spin" aria-hidden="true" />
                ) : (
                  <Save className="h-3 w-3 shrink-0" aria-hidden="true" />
                )}
                {savingKey === "logs" ? t("common.saving") : t("settings.auto.saveAndRun")}
              </button>
            </div>
            <p className="mt-1 text-xs text-zinc-600 dark:text-zinc-400">
              {t("settings.auto.logsDesc")}
            </p>
            <div className="mt-4 grid grid-cols-1 gap-3 @sm:grid-cols-2">
              <div>
                <label
                  htmlFor="qwitch-log-days"
                  className="mb-1 block text-xs text-zinc-600 dark:text-zinc-400"
                >
                  {t("settings.auto.logsDays")}
                </label>
                <input
                  id="qwitch-log-days"
                  type="number"
                  min={0}
                  max={3650}
                  value={logRetention.archiveAfterDays}
                  onChange={(e) => {
                    const parsed = Number(e.target.value);
                    const next = Number.isFinite(parsed)
                      ? Math.min(3650, Math.max(0, Math.floor(parsed)))
                      : 0;
                    setLogRetention({
                      ...logRetention,
                      archiveAfterDays: next,
                    });
                  }}
                  className="field-input w-full"
                />
              </div>
              <div>
                <label
                  htmlFor="qwitch-log-max"
                  className="mb-1 block text-xs text-zinc-600 dark:text-zinc-400"
                >
                  {t("settings.auto.logsMax")}
                </label>
                <input
                  id="qwitch-log-max"
                  type="number"
                  min={0}
                  max={100000}
                  value={logRetention.maxActiveCount}
                  onChange={(e) => {
                    const parsed = Number(e.target.value);
                    const next = Number.isFinite(parsed)
                      ? Math.min(100000, Math.max(0, Math.floor(parsed)))
                      : 0;
                    setLogRetention({
                      ...logRetention,
                      maxActiveCount: next,
                    });
                  }}
                  className="field-input w-full"
                />
              </div>
            </div>
          </div>
        </div>
        </div>
      )}

      {activeTab === "clients" && (
        <div
          role="tabpanel"
          id="settings-panel-clients"
          aria-labelledby="settings-tab-clients"
        >
        <div className="surface-card p-5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <div className="flex items-center gap-2 section-title">
                <FolderSearch className="h-4 w-4 text-indigo-500" aria-hidden="true" />
                {t("settings.clients.title")}
              </div>
              <p className="mt-1 text-xs text-zinc-600 dark:text-zinc-400">
                {t("settings.clients.desc")}
              </p>
            </div>
            <div className="flex items-center gap-2">
              <button
                type="button"
                disabled={clientRefreshing}
                onClick={async () => {
                  setClientRefreshing(true);
                  try {
                    await refreshClientStatuses();
                  } finally {
                    setClientRefreshing(false);
                  }
                }}
                className="btn btn-sm btn-secondary shrink-0 gap-1 whitespace-nowrap"
              >
                <RefreshCw
                  className={`h-3 w-3 shrink-0 ${clientRefreshing ? "animate-spin" : ""}`}
                  aria-hidden="true"
                />
                {clientRefreshing ? t("dashboard.detecting") : t("dashboard.redetect")}
              </button>
              <button
                type="button"
                disabled={savingKey === "paths"}
                aria-busy={savingKey === "paths"}
                onClick={async () => {
                  setSavingKey("paths");
                  try {
                    const ok = await saveAppSettings({ customClientPaths: pathDrafts });
                    if (ok) {
                      setPathDraftsDirty(false);
                      await refreshClientStatuses();
                    }
                  } finally {
                    setSavingKey(null);
                  }
                }}
                className="btn btn-sm btn-primary shrink-0 gap-1 whitespace-nowrap disabled:cursor-not-allowed disabled:opacity-60"
              >
                {savingKey === "paths" ? (
                  <Loader2 className="h-3 w-3 shrink-0 animate-spin" aria-hidden="true" />
                ) : (
                  <Save className="h-3 w-3 shrink-0" aria-hidden="true" />
                )}
                {savingKey === "paths" ? t("common.saving") : t("settings.clients.savePaths")}
              </button>
            </div>
          </div>

          <div className="mt-4 rounded-card border border-zinc-200 bg-zinc-50/70 p-3.5 dark:border-zinc-800 dark:bg-zinc-800/40">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2 section-title">
                <Network className="h-4 w-4 text-emerald-500" aria-hidden="true" />
                {t("gatewayPort.title")}
              </div>
              <code className="rounded bg-white px-2 py-1 font-mono text-label-xs tabular-nums text-zinc-700 dark:bg-zinc-900 dark:text-zinc-300">
                {gateway.host}:{gateway.port}
              </code>
            </div>
            <p className="mt-1 text-xs text-zinc-600 dark:text-zinc-400">
              {t("settings.clients.gatewayDesc")}
            </p>
            <div className="mt-3 flex flex-wrap items-center gap-2">
              <input
                type="number"
                min={1024}
                max={65535}
                disabled={portBusy}
                value={portInput}
                onChange={(e) => {
                  setPortInput(e.target.value);
                  setPortCheck(null);
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    void runPortApply();
                  }
                }}
                aria-label={t("settings.clients.portAria")}
                className="field-input w-40 font-mono text-sm"
              />
              <button
                type="button"
                disabled={portBusy}
                aria-busy={portChecking}
                onClick={() => void runPortCheck()}
                className="btn btn-sm btn-secondary gap-1 disabled:cursor-not-allowed disabled:opacity-60"
              >
                {portChecking ? <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" /> : null}
                {portChecking ? t("gatewayPort.checking") : t("gatewayPort.checkBtn")}
              </button>
              <button
                type="button"
                disabled={portBusy || Number(portInput.trim()) === gateway.port}
                title={
                  Number(portInput.trim()) === gateway.port
                    ? t("gatewayPort.unchangedTitle")
                    : undefined
                }
                aria-busy={portApplying}
                onClick={() => void runPortApply()}
                className="btn btn-sm btn-primary gap-1"
              >
                {portApplying ? <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" /> : null}
                {portApplying ? t("gatewayPort.applying") : t("gatewayPort.applyBtn")}
              </button>
            </div>
            {portCheck && (
              <div
                role={portCheck.available ? "status" : "alert"}
                className={`mt-2.5 flex items-start gap-2 rounded-inner border px-3 py-2 text-xs ${
                  portCheck.available
                    ? "border-emerald-500/30 tone-success"
                    : "border-rose-500/30 tone-danger"
                }`}
              >
                {portCheck.available ? (
                  <CheckCircle2 className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                ) : (
                  <XCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                )}
                <span>
                  {portCheck.message}
                  {portCheck.inUseBySelf ? t("gatewayPort.inUseBySelf") : ""}
                </span>
              </div>
            )}
          </div>

          <div className="mt-4 space-y-3">
            {orderedAdapters
              .filter((ad) => ad.capabilities.supportsClientSwitch)
              .map((ad) => {
                const status = clientStatuses[ad.id];
                return (
                  <div
                    key={ad.id}
                    className="rounded-card border border-zinc-100 bg-zinc-50/70 p-3.5 text-xs dark:border-zinc-800 dark:bg-zinc-800/40"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-2.5">
                        <ToolBrandIcon toolId={ad.id} size="sm" decorative />
                        <span className="font-semibold text-zinc-900 dark:text-zinc-100">
                          {getToolBrandMeta(ad.id, adapters).name}
                        </span>
                        <span className="font-mono text-label-xs text-zinc-500 dark:text-zinc-400">
                          {ad.id}
                        </span>
                      </div>
                      <span
                        title={
                          resolveRunningState(status) === "unknown"
                            ? t("clientStatus.probeFailedHint")
                            : undefined
                        }
                        className={`badge gap-1.5 ${
                          resolveRunningState(status) === "running"
                            ? "badge-success"
                            : "badge-neutral"
                        }`}
                      >
                        {resolveRunningState(status) === "running" && (
                          <span className="dot-success h-1.5 w-1.5 rounded-full" />
                        )}
                        {resolveRunningState(status) === "running"
                          ? t("settings.clients.running")
                          : resolveRunningState(status) === "unknown"
                            ? t("settings.clients.runningUnknown")
                            : t("settings.clients.notRunning")}
                      </span>
                    </div>

                    <div className="mt-2.5 grid grid-cols-1 gap-1.5 text-xs text-zinc-600 dark:text-zinc-400 @md:grid-cols-2">
                      <div className="truncate" title={status?.executablePath ?? t("settings.clients.notDetected")}>
                        <span className="text-zinc-500 dark:text-zinc-400">{t("settings.clients.detectedApp")}</span>
                        <span className="font-mono text-zinc-800 dark:text-zinc-200">
                          {status?.executablePath ?? t("settings.clients.notDetected")}
                        </span>
                      </div>
                      <div className="truncate" title={status?.configDir ?? t("settings.clients.unknown")}>
                        <span className="text-zinc-500 dark:text-zinc-400">{t("settings.clients.sessionDir")}</span>
                        <span className="font-mono text-zinc-800 dark:text-zinc-200">
                          {status?.configDir ?? t("settings.clients.unknown")}
                        </span>
                      </div>
                    </div>

                    <div className="mt-2.5">
                      <input
                        type="text"
                        value={pathDrafts[ad.id] ?? ""}
                        aria-label={t("settings.clients.customPathAria", { name: ad.name })}
                        onChange={(e) => {
                          setPathDrafts((prev) => ({ ...prev, [ad.id]: e.target.value }));
                          setPathDraftsDirty(true);
                        }}
                        placeholder={t("settings.clients.customPathPlaceholder")}
                        className="field-input w-full font-mono text-label-xs"
                      />
                    </div>
                  </div>
                );
              })}
          </div>
        </div>
        </div>
      )}

      {activeTab === "plugins" && (
        <div
          role="tabpanel"
          id="settings-panel-plugins"
          aria-labelledby="settings-tab-plugins"
        >
        <div className="grid grid-cols-1 gap-4 @lg:grid-cols-2">
          {onOpenOnboarding && (
            <div className="surface-card flex flex-wrap items-center justify-between gap-3 p-4 @lg:col-span-2">
              <div>
                <div className="text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                  {t("onboarding.settingsBannerTitle")}
                </div>
                <p className="mt-0.5 text-label-xs text-zinc-500 dark:text-zinc-400">
                  {t("onboarding.settingsBannerDesc")}
                </p>
              </div>
              <button
                type="button"
                onClick={onOpenOnboarding}
                className="btn btn-sm btn-secondary shrink-0"
              >
                {t("onboarding.settingsBannerAction")}
              </button>
            </div>
          )}
          <PluginCenterCard
            isTauriRuntime={isTauriRuntime}
            onToast={showToast}
            onPluginsChanged={() => {
              void reloadExternalPlugins();
            }}
          />
          <div className="surface-card p-5 @lg:col-span-2">
            <div className="flex items-center gap-2 section-title">
              <Puzzle className="h-4 w-4 text-sky-500" aria-hidden="true" />
              {t("settings.plugins.adaptersTitle")}
            </div>
            <div className="mt-3 grid grid-cols-1 gap-2.5 @md:grid-cols-3">
              {orderedAdapters.map((ad) => (
                <div
                  key={ad.id}
                  className="flex items-center justify-between gap-3 rounded-card border border-zinc-100 px-3 py-2.5 text-xs dark:border-zinc-800"
                >
                  <div className="flex min-w-0 items-center gap-2.5">
                    <ToolBrandIcon toolId={ad.id} size="sm" decorative />
                    <div className="min-w-0">
                      <div className="truncate font-semibold text-zinc-900 dark:text-zinc-100">
                        {getToolBrandMeta(ad.id, adapters).name}
                      </div>
                      <div className="truncate hint-text">
                        {getToolBrandMeta(ad.id, adapters).tagline}
                      </div>
                    </div>
                  </div>
                  <span
                    className="badge badge-neutral shrink-0"
                    title={
                      ad.capabilities.supportsDailyClaim
                        ? t("settings.plugins.capClaim")
                        : t("settings.plugins.capSwitch")
                    }
                  >
                    v{ad.version}
                  </span>
                </div>
              ))}
            </div>
          </div>

          {isTauriRuntime && (
            <div className="surface-card p-5 @lg:col-span-2">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div>
                  <div className="flex items-center gap-2 section-title">
                    <ShieldCheck className="h-4 w-4 text-emerald-500" aria-hidden="true" />
                    {t("settings.plugins.trustTitle")}
                  </div>
                  <p className="mt-1 text-xs text-zinc-600 dark:text-zinc-400">
                    {t("settings.plugins.trustDesc")}
                  </p>
                </div>
                <button
                  type="button"
                  disabled={savingKey === "plugins"}
                  aria-busy={savingKey === "plugins"}
                  onClick={async () => {
                    setSavingKey("plugins");
                    try {
                      const hashesDraft: Record<string, string> = {};
                      for (const id of trustedDraft) {
                        const plugin = externalPlugins.find((p) => p.id === id);
                        if (plugin?.contentHash) {
                          hashesDraft[id] = plugin.contentHash;
                        }
                      }
                      const ok = await saveAppSettings(
                        {
                          trustedAdapters: trustedDraft,
                          trustedAdapterHashes: hashesDraft,
                        },
                        true
                      );
                      if (ok) {
                        await reloadExternalPlugins();
                        showToast(t("settings.plugins.trustSavedToast"), "success");
                      }
                    } finally {
                      setSavingKey(null);
                    }
                  }}
                  className="btn btn-sm btn-primary shrink-0 gap-1 whitespace-nowrap disabled:cursor-not-allowed disabled:opacity-60"
                >
                  {savingKey === "plugins" ? (
                    <Loader2 className="h-3 w-3 shrink-0 animate-spin" aria-hidden="true" />
                  ) : (
                    <Save className="h-3 w-3 shrink-0" aria-hidden="true" />
                  )}
                  {savingKey === "plugins" ? t("common.saving") : t("settings.plugins.saveTrust")}
                </button>
              </div>
              {externalPlugins.length === 0 ? (
                <p className="mt-3 hint-text">
                  {t("settings.plugins.none")}
                </p>
              ) : (
                <div className="mt-3 space-y-2">
                  {externalPlugins.map((plugin) => {
                    const enabled = trustedDraft.includes(plugin.id);
                    return (
                      <div
                        key={plugin.id}
                        className="flex items-center justify-between gap-3 rounded-card border border-zinc-100 px-3 py-2.5 text-xs dark:border-zinc-800"
                      >
                        <div className="min-w-0">
                          <div className="truncate font-semibold text-zinc-900 dark:text-zinc-100">
                            {plugin.name}
                            <span className="ml-2 font-normal text-zinc-500 dark:text-zinc-400">
                              {plugin.id} · v{plugin.version}
                            </span>
                          </div>
                          {plugin.reserved && (
                            <div className="mt-0.5 text-xs text-rose-600 dark:text-rose-400">
                              {t("settings.plugins.reservedError")}
                            </div>
                          )}
                          {!plugin.reserved && plugin.hashMismatch && (
                            <div className="mt-0.5 text-xs text-amber-600 dark:text-amber-400">
                              {t("settings.plugins.hashMismatchWarn")}
                            </div>
                          )}
                        </div>
                        <button
                          type="button"
                          role="switch"
                          aria-checked={enabled}
                          aria-label={t("plugins.toggleAria", {
                            action: enabled ? t("plugins.actionDisable") : t("plugins.actionEnable"),
                            name: plugin.name,
                          })}
                          disabled={plugin.reserved}
                          onClick={() =>
                            setTrustedDraft((prev) =>
                              enabled ? prev.filter((id) => id !== plugin.id) : [...prev, plugin.id]
                            )
                          }
                          className={`relative h-5 w-9 shrink-0 rounded-full transition disabled:cursor-not-allowed disabled:opacity-40 ${
                            enabled ? "bg-emerald-500" : "bg-zinc-300 dark:bg-zinc-600"
                          }`}
                        >
                          <span
                            className={`absolute top-0.5 h-4 w-4 rounded-full bg-white transition-[left] duration-150 ease-[var(--ease-soft)] ${
                              enabled ? "left-4.5" : "left-0.5"
                            }`}
                          />
                        </button>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          )}
        </div>
        </div>
      )}

      {activeTab === "about" && (
        <div
          role="tabpanel"
          id="settings-panel-about"
          aria-labelledby="settings-tab-about"
        >
        <div className="grid grid-cols-1 gap-4 @lg:grid-cols-2">
          <UpdateCard />
          <div className="surface-card p-5 @lg:col-span-2">
            <div className="flex items-center gap-2 section-title">
              <Info className="h-4 w-4 text-brand-500" aria-hidden="true" />
              {t("settings.about.title")}
            </div>
            <p className="mt-1.5 text-xs leading-relaxed text-zinc-600 dark:text-zinc-400">
              {t("settings.about.desc")}
            </p>
            <div className="mt-3 grid grid-cols-1 gap-2 text-xs sm:grid-cols-3">
              <div className="rounded-card border border-zinc-100 bg-zinc-50/70 px-3 py-2 dark:border-zinc-800 dark:bg-zinc-800/40">
                <div className="text-label-xs text-zinc-500 dark:text-zinc-400">
                  {t("settings.about.protocolLabel")}
                </div>
                <div className="mt-0.5 font-medium text-zinc-800 dark:text-zinc-200">
                  OpenAI / Responses / Anthropic
                </div>
              </div>
              <div className="rounded-card border border-zinc-100 bg-zinc-50/70 px-3 py-2 dark:border-zinc-800 dark:bg-zinc-800/40">
                <div className="text-label-xs text-zinc-500 dark:text-zinc-400">
                  {t("settings.about.securityLabel")}
                </div>
                <div className="mt-0.5 font-medium text-zinc-800 dark:text-zinc-200">
                  {t("settings.about.securityValue")}
                </div>
              </div>
              <div className="rounded-card border border-zinc-100 bg-zinc-50/70 px-3 py-2 dark:border-zinc-800 dark:bg-zinc-800/40">
                <div className="text-label-xs text-zinc-500 dark:text-zinc-400">
                  {t("settings.about.repoLabel")}
                </div>
                <div className="mt-0.5 truncate font-mono text-label-xs text-zinc-800 dark:text-zinc-200">
                  LuckyOneTwoThree/Qwitch
                </div>
              </div>
            </div>
          </div>
        </div>
        </div>
      )}

      <ConfirmDialog
        open={restartConfirmOpen}
        title={t("settings.restartConfirmTitle")}
        description={t("settings.restartConfirmDesc", {
          count: pendingRestartAgents.length,
          names: formatNameList(pendingRestartAgents, resolvedLocale),
        })}
        confirmLabel={t("settings.restartConfirmBtn")}
        onCancel={() => setRestartConfirmOpen(false)}
        onConfirm={async () => {
          setRestartConfirmOpen(false);
          await restartRunningDesktopAgents();
        }}
      />
    </div>
  );
}
