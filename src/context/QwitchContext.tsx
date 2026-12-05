import React, { createContext, useContext, useMemo, useRef } from "react";
import { useLogStore } from "./useLogStore";
import { useSettingsStore } from "./useSettingsStore";
import { useFeedbackStore } from "./useFeedbackStore";
import { useAccountStore } from "./useAccountStore";
import { useApiProviderStore } from "./useApiProviderStore";
import type {
  AddApiProviderKeyInput,
  ApiManualModelEntry,
  ApiProviderRecord,
  ApiProviderTestInput,
  ApiProviderTestResult,
  SaveApiProviderInput,
  UpdateApiProviderKeyInput,
} from "../types/apiProvider";
import type {
  AccountSummary,
  ActionLogCleanupRequest,
  ActionLogItem,
  ActionLogStats,
  AdapterManifest,
  AppSettings,
  AppUpdateInfo,
  AuthMethod,
  BatchProgressState,
  ClientHostStatus,
  HttpClaimResult,
  LocalAccountPreview,
  LogScope,
  ProfileInspectResult,
  SwitchDialogState,
  ToastState,
  ToastTone,
  ToolId,
} from "../types/qwitch";

interface QwitchContextValue {
  isTauriRuntime: boolean;
  isInitializing: boolean;
  adapters: AdapterManifest[];
  accounts: AccountSummary[];
  logs: ActionLogItem[];
  logScope: "active" | "archived";
  setLogScope: (scope: "active" | "archived") => void;
  logStats: ActionLogStats;
  hasMoreLogs: boolean;
  loadMoreLogs: () => Promise<void>;
  theme: "light" | "dark";
  toggleTheme: () => void;
  appSettings: AppSettings;
  jitterRangeMs: [number, number];
  setJitterRangeMs: (range: [number, number]) => void;
  logRetention: { archiveAfterDays: number; maxActiveCount: number };
  setLogRetention: (next: { archiveAfterDays: number; maxActiveCount: number }) => void;
  customClientPaths: Record<string, string>;
  clientStatuses: Record<string, ClientHostStatus>;
  saveAppSettings: (next: Partial<AppSettings>, silent?: boolean) => Promise<boolean>;
  refreshClientStatuses: (toolIds?: ToolId[]) => Promise<void>;
  reconcileActiveAccounts: () => Promise<void>;
  refreshAccountQuota: (accountId: string) => Promise<void>;
  refreshAccountQuotas: (accountIds: string[]) => Promise<{ success: number; failed: number }>;
  refreshAllQuotas: (toolId?: ToolId) => Promise<boolean>;
  claimDailyBatch: (targetIds?: string[], toolId?: ToolId, includeUnknown?: boolean) => Promise<void>;
  /** 豆包手动领取第一步：纯 HTTP 领取（不启动客户端）。 */
  claimDoubaoworkHttp: (accountId: string) => Promise<HttpClaimResult>;
  /** 豆包手动领取第二步：切到该账号并拉起客户端。 */
  switchAccountForClaim: (accountId: string) => Promise<{
    switched: boolean;
    livenessConfirmed: boolean;
    note?: string | null;
  }>;
  /** 手动领取核验：静默刷新额度，返回最新签到状态。 */
  verifyClaimStatus: (accountId: string) => Promise<string>;
  requestColdSwitch: (account: AccountSummary) => void;
  cancelColdSwitch: () => void;
  confirmColdSwitch: () => Promise<void>;
  importAccount: (
    toolId: ToolId,
    label: string,
    method: AuthMethod,
    rawInput?: string,
    targetAccountId?: string,
    profileDir?: string,
    devicePlatform?: string
  ) => Promise<void>;
  launchToolProfile: (toolId: ToolId, profileDir: string) => Promise<string>;
  pickFolder: (defaultPath?: string) => Promise<string | null>;
  pickFile: (defaultPath?: string) => Promise<string | null>;
  inspectProfileDir: (toolId: ToolId, profileDir: string) => Promise<ProfileInspectResult>;
  previewLocalAccount: (toolId: ToolId, accountId?: string) => Promise<LocalAccountPreview>;
  renameAccount: (accountId: string, label: string) => Promise<void>;
  toggleAccountDisabled: (accountId: string) => Promise<void>;
  toggleAccountsDisabled: (
    accountIds: string[],
    disabled: boolean
  ) => Promise<{ success: number; failed: number }>;
  recoverAccount: (accountId: string) => Promise<void>;
  /// 启动工具官方客户端（用于让客户端自行刷新托管凭据）
  launchToolClient: (toolId: string) => Promise<void>;
  captureLocalSession: (accountId: string) => Promise<boolean>;
  deleteAccount: (accountId: string) => Promise<void>;
  archiveLogs: (
    request: ActionLogCleanupRequest,
    feedbackLabel?: string | ((count: number) => string)
  ) => Promise<number | null>;
  unarchiveLogs: (
    request: ActionLogCleanupRequest,
    feedbackLabel?: string | ((count: number) => string)
  ) => Promise<number | null>;
  deleteLogs: (
    request: ActionLogCleanupRequest,
    feedbackLabel?: string | ((count: number) => string)
  ) => Promise<number | null>;
  exportLogs: (scope?: LogScope, archiveAfterExport?: boolean) => Promise<void>;
  quitApp: () => Promise<void>;
  cstDayKey: string;
  resetSettingsDrafts: () => void;
  apiProviders: ApiProviderRecord[];
  saveApiProvider: (input: SaveApiProviderInput) => Promise<ApiProviderRecord | null>;
  deleteApiProvider: (id: string) => Promise<boolean>;
  toggleApiProvider: (id: string, enabled: boolean) => Promise<void>;
  testApiProvider: (input: ApiProviderTestInput) => Promise<ApiProviderTestResult>;
  addApiProviderKey: (input: AddApiProviderKeyInput) => Promise<AccountSummary | null>;
  updateApiProviderKey: (input: UpdateApiProviderKeyInput) => Promise<AccountSummary | null>;
  saveApiProviderModels: (id: string, models: ApiManualModelEntry[]) => Promise<boolean>;
}

const QwitchContext = createContext<QwitchContextValue | null>(null);

/**
 * 高频反馈域：toast、批量进度、切号弹窗、更新状态。
 *
 * 这些状态变化频繁（轮询/逐账号进度），独立成 context 后只有真正消费它们的
 * 组件会重渲染，避免账号列表、日志等大列表被一并刷新。
 */
export interface FeedbackContextValue {
  toast: ToastState | null;
  showToast: (message: string, tone?: ToastTone) => void;
  dismissToast: () => void;
  pauseToast?: () => void;
  resumeToast?: () => void;
  batchProgress: BatchProgressState | null;
  dismissBatchProgress: () => void;
  switchDialog: SwitchDialogState;
  updateInfo: AppUpdateInfo | null;
  updateChecking: boolean;
  updateError: string | null;
  checkAppUpdate: (options?: {
    force?: boolean;
    silent?: boolean;
  }) => Promise<AppUpdateInfo | null>;
}

const FeedbackContext = createContext<FeedbackContextValue | null>(null);

const detectTauriRuntime = () =>
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

const detectTrayWindow = () =>
  typeof window !== "undefined" &&
  new URLSearchParams(window.location.search).get("view") === "tray";

export function QwitchProvider({ children }: { children: React.ReactNode }) {
  const isTauriRuntime = detectTauriRuntime();
  const isTrayWindow = detectTrayWindow();
  // Feedback 域 store：toast/更新/批量进度/切号弹窗
  const feedbackStore = useFeedbackStore({ isTauriRuntime });
  const {
    toast,
    showToast,
    dismissToast,
    pauseToast,
    resumeToast,
    updateInfo,
    updateChecking,
    updateError,
    checkAppUpdate,
    batchProgress,
    setBatchProgress,
    switchDialog,
    setSwitchDialog,
    dismissBatchProgress,
  } = feedbackStore;

  // 主流程共享的待领取标记（Settings store 关闭自动领取时清除；Account store 消费）
  const pendingAutoClaimRef = useRef(false);

  // Log 域 store
  const logStore = useLogStore({ isTauriRuntime, showToast });
  const {
    logs,
    logScope,
    setLogScope,
    logStats,
    hasMoreLogs,
    loadMoreLogs,
    refreshLogs,
    appendLog,
    archiveLogs,
    unarchiveLogs,
    deleteLogs,
    exportLogs,
    requestSnapshot,
    commitSnapshot,
    resetPagination,
  } = logStore;

  // Settings 域 store
  const settingsStore = useSettingsStore({ isTauriRuntime, showToast, pendingAutoClaimRef });
  const {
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
  } = settingsStore;

  // Account 域 store（组合以上三个 store，承载账号池/查额/领取/切号/导入/同步编排）
  const accountStore = useAccountStore({
    isTauriRuntime,
    isTrayWindow,
    showToast,
    checkAppUpdate,
    appendLog,
    refreshLogs,
    requestSnapshot,
    commitSnapshot,
    logScope,
    resetPagination,
    jitterRangeMs,
    appSettings,
    appSettingsRef,
    applyIncomingSettings,
    batchProgress,
    setBatchProgress,
    switchDialog,
    setSwitchDialog,
    pendingAutoClaimRef,
  });
  const {
    isInitializing,
    adapters,
    accounts,
    clientStatuses,
    cstDayKey,
    refreshClientStatuses,
    reconcileActiveAccounts,
    refreshAccountQuota,
    refreshAccountQuotas,
    refreshAllQuotas,
    claimDailyBatch,
    claimDoubaoworkHttp,
    switchAccountForClaim,
    verifyClaimStatus,
    requestColdSwitch,
    cancelColdSwitch,
    confirmColdSwitch,
    importAccount,
    launchToolProfile,
    pickFolder,
    pickFile,
    inspectProfileDir,
    previewLocalAccount,
    renameAccount,
    toggleAccountDisabled,
    toggleAccountsDisabled,
    recoverAccount,
    launchToolClient,
    captureLocalSession,
    deleteAccount,
    refreshAccounts,
    quitApp,
  } = accountStore;

  const {
    apiProviders,
    saveApiProvider,
    deleteApiProvider,
    toggleApiProvider,
    testApiProvider,
    addApiProviderKey,
    updateApiProviderKey,
    saveApiProviderModels,
  } = useApiProviderStore({
    isTauriRuntime,
    isTrayWindow,
    showToast,
    refreshAccounts,
  });

  const contextValue = useMemo<QwitchContextValue>(
    () => ({
      isTauriRuntime,
      isInitializing,
      adapters,
      accounts,
      logs,
      logScope,
      setLogScope,
      logStats,
      hasMoreLogs,
      loadMoreLogs,
      theme,
      toggleTheme,
      appSettings,
      jitterRangeMs,
      setJitterRangeMs,
      logRetention,
      setLogRetention,
      customClientPaths,
      clientStatuses,
      saveAppSettings,
      refreshClientStatuses,
      reconcileActiveAccounts,
      refreshAccountQuota,
      refreshAccountQuotas,
      refreshAllQuotas,
      claimDailyBatch,
      claimDoubaoworkHttp,
      switchAccountForClaim,
      verifyClaimStatus,
      requestColdSwitch,
      cancelColdSwitch,
      confirmColdSwitch,
      importAccount,
      launchToolProfile,
      pickFolder,
      pickFile,
      inspectProfileDir,
      previewLocalAccount,
      renameAccount,
      toggleAccountDisabled,
      toggleAccountsDisabled,
      recoverAccount,
      launchToolClient,
      captureLocalSession,
      deleteAccount,
      archiveLogs,
      unarchiveLogs,
      deleteLogs,
      exportLogs,
      quitApp,
      cstDayKey,
      resetSettingsDrafts,
      apiProviders,
      saveApiProvider,
      deleteApiProvider,
      toggleApiProvider,
      testApiProvider,
      addApiProviderKey,
      updateApiProviderKey,
      saveApiProviderModels,
    }),
    [
      isTauriRuntime,
      isInitializing,
      adapters,
      accounts,
      logs,
      logScope,
      setLogScope,
      logStats,
      hasMoreLogs,
      loadMoreLogs,
      theme,
      toggleTheme,
      appSettings,
      jitterRangeMs,
      setJitterRangeMs,
      logRetention,
      setLogRetention,
      customClientPaths,
      clientStatuses,
      saveAppSettings,
      refreshClientStatuses,
      reconcileActiveAccounts,
      refreshAccountQuota,
      refreshAccountQuotas,
      refreshAllQuotas,
      claimDailyBatch,
      claimDoubaoworkHttp,
      switchAccountForClaim,
      verifyClaimStatus,
      requestColdSwitch,
      cancelColdSwitch,
      confirmColdSwitch,
      importAccount,
      launchToolProfile,
      pickFolder,
      pickFile,
      inspectProfileDir,
      previewLocalAccount,
      renameAccount,
      toggleAccountDisabled,
      toggleAccountsDisabled,
      recoverAccount,
      launchToolClient,
      captureLocalSession,
      deleteAccount,
      archiveLogs,
      unarchiveLogs,
      deleteLogs,
      exportLogs,
      quitApp,
      cstDayKey,
      resetSettingsDrafts,
      apiProviders,
      saveApiProvider,
      deleteApiProvider,
      toggleApiProvider,
      testApiProvider,
      addApiProviderKey,
      updateApiProviderKey,
      saveApiProviderModels,
    ]
  );

  const feedbackValue = useMemo<FeedbackContextValue>(
    () => ({
      toast,
      showToast,
      dismissToast,
      pauseToast,
      resumeToast,
      batchProgress,
      dismissBatchProgress,
      switchDialog,
      updateInfo,
      updateChecking,
      updateError,
      checkAppUpdate,
    }),
    [
      toast,
      showToast,
      dismissToast,
      pauseToast,
      resumeToast,
      batchProgress,
      dismissBatchProgress,
      switchDialog,
      updateInfo,
      updateChecking,
      updateError,
      checkAppUpdate,
    ]
  );

  return (
    <QwitchContext.Provider value={contextValue}>
      <FeedbackContext.Provider value={feedbackValue}>{children}</FeedbackContext.Provider>
    </QwitchContext.Provider>
  );
}

export function useQwitch() {
  const ctx = useContext(QwitchContext);
  if (!ctx) throw new Error("useQwitch must be used within QwitchProvider");
  return ctx;
}

export function useFeedback() {
  const ctx = useContext(FeedbackContext);
  if (!ctx) throw new Error("useFeedback must be used within QwitchProvider");
  return ctx;
}

export function useOptionalQwitch() {
  return useContext(QwitchContext);
}
