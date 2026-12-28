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
  /** 账号快照是否成功读取过（失败时的空列表不可用于引导判定） */
  hasAccountSnapshot: boolean;
  /** API 厂商快照是否成功读取过 */
  hasApiProviderSnapshot: boolean;
  /** 重新拉取账号/适配器/日志/设置快照（启动期读取失败后的引导判定重试使用） */
  refreshAccounts: () => Promise<boolean>;
  /** 重新拉取 API 厂商快照 */
  refreshApiProviders: () => Promise<void>;
  adapters: AdapterManifest[];
  accounts: AccountSummary[];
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
  quitApp: () => Promise<void>;
  cstDayKey: string;
  resetSettingsDrafts: () => void;
  apiProviders: ApiProviderRecord[];
  saveApiProvider: (input: SaveApiProviderInput) => Promise<ApiProviderRecord | null>;
  deleteApiProvider: (id: string, purgeUsage?: boolean) => Promise<boolean>;
  toggleApiProvider: (id: string, enabled: boolean) => Promise<void>;
  testApiProvider: (input: ApiProviderTestInput) => Promise<ApiProviderTestResult>;
  addApiProviderKey: (input: AddApiProviderKeyInput) => Promise<AccountSummary | null>;
  updateApiProviderKey: (input: UpdateApiProviderKeyInput) => Promise<AccountSummary | null>;
  saveApiProviderModels: (id: string, models: ApiManualModelEntry[]) => Promise<boolean>;
}

const QwitchContext = createContext<QwitchContextValue | null>(null);

/**
 * 日志域 Context：logs、分页、归档/清理/导出操作。
 *
 * 独立出 QwitchContext，避免日志追加/翻页时触发账号卡片、设置页、托盘等无关组件重渲染。
 */
export interface LogContextValue {
  logs: ActionLogItem[];
  logScope: "active" | "archived";
  setLogScope: (scope: "active" | "archived") => void;
  logStats: ActionLogStats;
  hasMoreLogs: boolean;
  loadMoreLogs: () => Promise<void>;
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
}

const LogContext = createContext<LogContextValue | null>(null);

/**
 * 高频反馈域：toast、批量进度、切号弹窗、更新状态。
 *
 * 这些状态变化频繁（轮询/逐账号进度），独立成 context 后只有真正消费它们的
 * 组件会重渲染，避免账号列表、日志等大列表被一并刷新。
 */
export interface FeedbackContextValue {
  showToast: (message: string, tone?: ToastTone) => void;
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

export interface ToastContextValue {
  toast: ToastState | null;
  dismissToast: () => void;
  pauseToast?: () => void;
  resumeToast?: () => void;
}

export interface ToastActionsContextValue {
  showToast: (message: string, tone?: ToastTone) => void;
  dismissToast: () => void;
  pauseToast?: () => void;
  resumeToast?: () => void;
}

export interface AppStatusContextValue {
  batchRunning: boolean;
  batchActive: boolean;
  updateAvailable: boolean;
  latestVersion: string;
}

const ToastActionsContext = createContext<ToastActionsContextValue | null>(null);
const ToastContext = createContext<ToastContextValue | null>(null);
const AppStatusContext = createContext<AppStatusContextValue | null>(null);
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
    hasAccountSnapshot,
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
    hasApiProviderSnapshot,
    refreshApiProviders,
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
      hasAccountSnapshot,
      hasApiProviderSnapshot,
      refreshAccounts,
      refreshApiProviders,
      adapters,
      accounts,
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
      hasAccountSnapshot,
      hasApiProviderSnapshot,
      refreshAccounts,
      refreshApiProviders,
      adapters,
      accounts,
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

  const logValue = useMemo<LogContextValue>(
    () => ({
      logs,
      logScope,
      setLogScope,
      logStats,
      hasMoreLogs,
      loadMoreLogs,
      archiveLogs,
      unarchiveLogs,
      deleteLogs,
      exportLogs,
    }),
    [
      logs,
      logScope,
      setLogScope,
      logStats,
      hasMoreLogs,
      loadMoreLogs,
      archiveLogs,
      unarchiveLogs,
      deleteLogs,
      exportLogs,
    ]
  );

  const feedbackValue = useMemo<FeedbackContextValue>(
    () => ({
      showToast,
      batchProgress,
      dismissBatchProgress,
      switchDialog,
      updateInfo,
      updateChecking,
      updateError,
      checkAppUpdate,
    }),
    [
      showToast,
      batchProgress,
      dismissBatchProgress,
      switchDialog,
      updateInfo,
      updateChecking,
      updateError,
      checkAppUpdate,
    ]
  );

  const toastValue = useMemo<ToastContextValue>(
    () => ({ toast, dismissToast, pauseToast, resumeToast }),
    [toast, dismissToast, pauseToast, resumeToast]
  );

  const toastActionsValue = useMemo<ToastActionsContextValue>(
    () => ({ showToast, dismissToast, pauseToast, resumeToast }),
    [showToast, dismissToast, pauseToast, resumeToast]
  );

  const batchRunning = Boolean(batchProgress?.running);
  const batchActive = Boolean(batchProgress);
  const updateAvailable = Boolean(updateInfo?.updateAvailable);
  const latestVersion = updateInfo?.latestVersion ?? "";
  const appStatusValue = useMemo<AppStatusContextValue>(
    () => ({ batchRunning, batchActive, updateAvailable, latestVersion }),
    [batchRunning, batchActive, updateAvailable, latestVersion]
  );

  return (
    <QwitchContext.Provider value={contextValue}>
      <LogContext.Provider value={logValue}>
        <ToastActionsContext.Provider value={toastActionsValue}>
          <ToastContext.Provider value={toastValue}>
            <AppStatusContext.Provider value={appStatusValue}>
              <FeedbackContext.Provider value={feedbackValue}>{children}</FeedbackContext.Provider>
            </AppStatusContext.Provider>
          </ToastContext.Provider>
        </ToastActionsContext.Provider>
      </LogContext.Provider>
    </QwitchContext.Provider>
  );
}

export function useQwitch() {
  const ctx = useContext(QwitchContext);
  if (!ctx) throw new Error("useQwitch must be used within QwitchProvider");
  return ctx;
}

export function useLogs() {
  const ctx = useContext(LogContext);
  if (!ctx) throw new Error("useLogs must be used within QwitchProvider");
  return ctx;
}

export function useOptionalLogs() {
  return useContext(LogContext);
}

export function useFeedback() {
  const ctx = useContext(FeedbackContext);
  if (!ctx) throw new Error("useFeedback must be used within QwitchProvider");
  return ctx;
}

export function useToastActions() {
  const ctx = useContext(ToastActionsContext);
  if (!ctx) throw new Error("useToastActions must be used within QwitchProvider");
  return ctx;
}

export function useToastState() {
  const ctx = useContext(ToastContext);
  if (!ctx) throw new Error("useToastState must be used within QwitchProvider");
  return ctx;
}

export function useAppStatus() {
  const ctx = useContext(AppStatusContext);
  if (!ctx) throw new Error("useAppStatus must be used within QwitchProvider");
  return ctx;
}

export function useOptionalQwitch() {
  return useContext(QwitchContext);
}
