export type BackupMode = "migration" | "disaster_recovery";

export type BackupConflictStrategy = "skip" | "overwrite";

export interface ExportBackupResult {
  filePath: string;
  mode: BackupMode;
  fileSizeBytes: number;
  accountsCount: number;
  apiProvidersCount: number;
  poolsCount: number;
  needsReauthLabels: string[];
  frozen: boolean;
}

export interface BackupPreviewAccountItem {
  toolId: string;
  label: string;
  needsReauth: boolean;
  coldSwitchNeedsRebind: boolean;
}

export interface BackupPreviewReport {
  formatVersion: number;
  appVersion: string;
  backupMode: BackupMode;
  createdAt: string;
  sourceOs: string;
  isSameMachine: boolean;
  downgradedToCrossMachine: boolean;
  newAccountsCount: number;
  conflictAccountsCount: number;
  needsReauthAccounts: BackupPreviewAccountItem[];
  coldSwitchRebindAccounts: BackupPreviewAccountItem[];
  newApiProvidersCount: number;
  conflictApiProvidersCount: number;
  newPoolsCount: number;
  conflictPoolsCount: number;
  emptyDedicatedPoolsToMerge: string[];
  agentBindingsCount: number;
  externalPluginHints: string[];
  backupGatewayPort: number | null;
  gatewayPortConflict: boolean;
  includesLargeSnapshots?: boolean;
  backupFileSizeBytes?: number;
}

export interface ApplyBackupResult {
  importedAccounts: number;
  skippedAccounts: number;
  overwrittenAccounts: number;
  importedApiProviders: number;
  importedPools: number;
  mergedEmptyPools: string[];
  needsReauthAccounts: BackupPreviewAccountItem[];
  coldSwitchRebindAccounts: BackupPreviewAccountItem[];
  externalPluginHints: string[];
  rollbackBackupPath: string | null;
  gatewayPortConflict: boolean;
  effectiveGatewayPort: number;
  effectiveCloseToTray: boolean;
  downgradedToCrossMachine: boolean;
}
