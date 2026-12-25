import React, { useEffect, useState } from "react";
import {
  AlertCircle,
  ArrowLeftRight,
  Check,
  ClipboardPaste,
  Clock,
  Cpu,
  ExternalLink,
  Globe,
  Link2,
  Loader2,
  PanelRightOpen,
  PauseCircle,
  Pencil,
  PlayCircle,
  RefreshCw,
  RotateCcw,
  Sparkles,
  Trash2,
  X,
} from "lucide-react";
import type { AccountSummary, AuthMethod } from "../types/qwitch";
import { AccountStatusBadge, ClaimStatusBadge } from "./StatusBadge";
import { ToolBrandIcon } from "./ToolBrandIcon";
import { getToolBrandMeta } from "../domain/toolRegistry";
import {
  getClaimReadiness,
  getEffectiveClaimStatus,
  isManualClaimOnlyTool,
} from "../domain/selectors";
import { formatRelativeSyncTime, isSnapshotStale } from "../domain/time";
import { useFeedback, useQwitch } from "../context/QwitchContext";
import { formatDateTime, formatNumber, useI18n } from "../i18n";
import { localizeBackendError } from "../i18n/backendErrors";
import { localizedQuotaUnit } from "../domain/quotaText";
import { ConfirmDialog } from "./ui/ConfirmDialog";
import { DoubaoManualClaimModal } from "./DoubaoManualClaimModal";
import { OverflowMenu } from "./ui/OverflowMenu";

function formatQuotaNumber(value: number): string {
  const rounded = Math.round(value * 100) / 100;
  return formatNumber(rounded, { maximumFractionDigits: 2 });
}

export const AccountCard = React.memo(function AccountCard({
  account,
  onOpenBindModal,
  onOpenDetail,
  highlighted = false,
  onActiveChange,
}: {
  account: AccountSummary;
  onOpenBindModal?: (account: AccountSummary, preferredMethod?: AuthMethod) => void;
  onOpenDetail?: (account: AccountSummary) => void;
  /** 仪表盘「需手动领取」跳转定位时的短暂高亮 */
  highlighted?: boolean;
  /** 卡片内有进行中的交互（弹窗/重命名/请求中）时通知外层，便于虚拟列表保留其挂载状态 */
  onActiveChange?: (active: boolean) => void;
}) {
  const {
    refreshAccountQuota,
    claimDailyBatch,
    requestColdSwitch,
    recoverAccount,
    launchToolClient,
    captureLocalSession,
    deleteAccount,
    importAccount,
    previewLocalAccount,
    renameAccount,
    toggleAccountDisabled,
    adapters,
    isTauriRuntime,
  } = useQwitch();
  const { batchProgress, showToast } = useFeedback();
  const { t } = useI18n();

  const [refreshing, setRefreshing] = useState(false);
  const [manualClaimOpen, setManualClaimOpen] = useState(false);
  const [manualClaimMessage, setManualClaimMessage] = useState<string | undefined>(undefined);
  const [recovering, setRecovering] = useState(false);
  const [launchingClient, setLaunchingClient] = useState(false);
  const [associating, setAssociating] = useState(false);
  const [oauthLaunching, setOauthLaunching] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const [togglingStatus, setTogglingStatus] = useState(false);
  const [confirmDeleteOpen, setConfirmDeleteOpen] = useState(false);
  const [editingLabel, setEditingLabel] = useState(false);
  const [labelDraft, setLabelDraft] = useState(account.label);
  const [localPreview, setLocalPreview] = useState<
    Awaited<ReturnType<typeof previewLocalAccount>> | null
  >(null);
  const [confirmImportLocalOpen, setConfirmImportLocalOpen] = useState(false);

  const interactionActive =
    refreshing ||
    manualClaimOpen ||
    recovering ||
    launchingClient ||
    associating ||
    oauthLaunching ||
    renaming ||
    togglingStatus ||
    confirmDeleteOpen ||
    editingLabel ||
    Boolean(localPreview) ||
    confirmImportLocalOpen;
  useEffect(() => {
    onActiveChange?.(interactionActive);
    return () => onActiveChange?.(false);
  }, [interactionActive, onActiveChange]);

  const adapter = adapters.find((a) => a.id === account.toolId);
  const toolMeta = getToolBrandMeta(account.toolId, adapters);
  // 历史自动标签是「{tool_id} 账号」成品串；展示时按当前语种重渲染，自定义备注保持原文。
  const displayLabel = (() => {
    if (account.labelKey === "account.autoLabel") {
      let toolId = account.toolId;
      try {
        const params = JSON.parse(account.labelParams ?? "{}") as { tool?: string };
        if (params.tool) toolId = params.tool;
      } catch {
        /* keep toolId */
      }
      return t("account.autoLabel", {
        tool: getToolBrandMeta(toolId, adapters).name,
      });
    }
    const suffix = " 账号";
    if (!account.label.endsWith(suffix)) return account.label;
    const prefix = account.label.slice(0, -suffix.length);
    return prefix === account.toolId
      ? t("account.autoLabel", { tool: toolMeta.name })
      : account.label;
  })();
  const isHealthy = account.status === "active";
  const isDisabled = account.status === "disabled";
  const canClaim = isHealthy && Boolean(adapter?.capabilities.supportsDailyClaim);
  const canQuery = adapter?.capabilities.supportsQuotaQuery === true;
  const canSwitch = adapter?.capabilities.supportsClientSwitch === true;
  const supportsWebviewOAuth =
    adapter?.capabilities.authMethods.includes("webview_oauth") ?? false;
  const needsRecovery = account.status === "expired" || account.status === "risk_paused";
  /// 凭据由官方客户端托管并自行轮换的工具（如本机导入的码道 CodeArts）。
  /// 走独立 OAuth 授权的 CodeArts 账号由 Qwitch 自动续期，不再提示仅客户端托管。
  const clientManagedCredential =
    account.toolId === "codearts" && account.renewalMode !== "auto_refresh";
  const missingApiToken = account.hasApiToken === false;
  const missingLocalSnapshot = canSwitch && account.hasLocalSnapshot === false;
  // 豆包改为「手动两级领取」：先纯 HTTP（不启动客户端），失败再引导打开客户端签到。
  // 「当日被拒」阻断已被证伪，但**缺本机快照**仍是硬约束：非在登账号只能靠切号拉起
  // 客户端，而单账号切号没有缺快照守卫，撞上去只会失败——所以继续禁用并引导补快照。
  const isManualClaimTool = isManualClaimOnlyTool(account.toolId);
  // 领取就绪状态统一由 selectors 判定（与托盘/批量/统计同源）
  const claimReadiness = getClaimReadiness(account, adapters);
  const claimNeedsSnapshot = claimReadiness.state === "need_snapshot";
  const isBatchRunning = Boolean(batchProgress?.running);
  const effectiveClaimStatus = getEffectiveClaimStatus(account);

  const buckets = account.latestQuota?.buckets ?? [];
  const primaryBucket = buckets[0];
  const secondaryBuckets = buckets.slice(1);
  const isQoderClaimBucket =
    account.toolId === "qoder_cn" && primaryBucket?.key === "daily_credits";
  // 百分比桶：适配器拿不到绝对额度时，只能以 total = 100 / unit = "%" 表达水位。
  // 这类桶的 remaining 本身就是百分比，重复渲染「x / 100 %」纯属噪音。
  const isPercentBucket = primaryBucket?.unit === "%";
  // 余额型桶：服务端只给剩余、没有可信总量（LobsterAI 跨池积分）。
  // 这时既不能算百分比，也不该画进度条，只报剩余数字。
  const isBalanceOnlyBucket = Boolean(
    primaryBucket && primaryBucket.hasTotal === false && !isPercentBucket
  );

  // 额度快照新鲜度：只有今日同步过的快照才代表当前水位，
  // 昨日快照必须在界面上明确标注，否则用户会把陈旧额度当成实时额度。
  const quotaFetchedAt = account.latestQuota?.fetchedAt;
  const quotaStale = isSnapshotStale(quotaFetchedAt);
  const syncLabel = quotaFetchedAt
    ? formatRelativeSyncTime(quotaFetchedAt)
    : account.latestQuota
      ? t("time.synced")
      : t("card.notSynced");

  const handleRefresh = async () => {
    setRefreshing(true);
    try {
      await refreshAccountQuota(account.id);
    } finally {
      setRefreshing(false);
    }
  };

  /**
   * 豆包手动领取：先纯 HTTP（不启动/结束客户端），失败再引导打开客户端签到。
   * 「今日已签过」等幂等结果只做信息提示，不再把账号锁一整天。
   */
  /**
   * 豆包领取：**一律手动**，后台不发任何写请求。
   *
   * 此前在登账号会先试一次 `landing/checkin`，失败再引导；实测下来这条"先试
   * 后兜底"的链路有三个自伤风险：
   * 1. 服务端可能已落账但响应被 AGW 兜底成 710010702 → 当天名额被这次"失败"
   *    的请求消耗掉，用户再去客户端点签到就变成"今日已领"；
   * 2. 写接口的 `Set-Cookie` 轮换没有任何回写（`claim_daily` 不像
   *    `refresh_credential` 那样 `merge_set_cookies`），客户端与库里的会话
   *    会和服务端漂移；
   * 3. 失败若映射成 RateLimited / AuthExpired，账号会被写成 risk_paused /
   *    expired，卡片领取入口直接消失 —— 用户看到的就是"无法领取"。
   *
   * 现在只负责把弹窗打开：在登账号直接进等待态，其余走「打开客户端」引导。
   */
  const handleDoubaoClaim = () => {
    setManualClaimMessage(
      account.isActiveOnClient
        ? undefined
        : t("claim.manual.needsDesktop", { label: displayLabel })
    );
    setManualClaimOpen(true);
  };

  const handleRecover = async () => {
    setRecovering(true);
    try {
      await recoverAccount(account.id);
    } finally {
      setRecovering(false);
    }
  };

  /// CodeArts 凭据由客户端托管并一次性轮换，Qwitch 不代刷。
  /// 过期时引导用户拉起客户端完成刷新，再回来重新导入。
  const handleLaunchClient = async () => {
    if (launchingClient) return;
    setLaunchingClient(true);
    try {
      await launchToolClient(account.toolId);
    } finally {
      setLaunchingClient(false);
    }
  };

  const handleDirectOAuth = async () => {
    if (oauthLaunching) return;
    if (!supportsWebviewOAuth && onOpenBindModal) {
      onOpenBindModal(account);
      return;
    }
    setOauthLaunching(true);
    try {
      await importAccount(account.toolId, "", "webview_oauth", undefined, account.id);
    } catch {
      // 错误提示由 context 统一展示
    } finally {
      setOauthLaunching(false);
    }
  };

  const handleAssociateLocal = async () => {
    setAssociating(true);
    try {
      // Qoder 的 auth.v1.dat 为 Chromium Safe Storage 加密，import_from_local
      // 无法解密，因此走专用采集路径：后端原样读取字节 + 校验本机登录 uid，
      // 成功后该账号即获得 LocalSnapshot，可正常切号。
      if (account.toolId === "qoder_cn" && isTauriRuntime) {
        await captureLocalSession(account.id);
        return;
      }

      if (!isTauriRuntime) {
        await importAccount(account.toolId, "", "local_import", undefined, account.id).catch(
          () => {}
        );
        return;
      }

      // 先只读预检本机登录账号，避免在错误卡片上反复触发后端拒绝
      let preview: Awaited<ReturnType<typeof previewLocalAccount>>;
      try {
        preview = await previewLocalAccount(account.toolId, account.id);
      } catch (err) {
        showToast(t("card.readLocalSessionFailed", { err: localizeBackendError(String(err)) }), "error");
        return;
      }

      if (preview.matchesTarget) {
        await importAccount(account.toolId, "", "local_import", undefined, account.id).catch(
          () => {}
        );
        return;
      }

      const localName = preview.displayName?.trim() || preview.uidMasked;
      if (preview.isFallbackUid) {
        showToast(
          t("card.localAccountUnrecognized"),
          "warning"
        );
        return;
      }
      if (preview.matchedAccountId) {
        showToast(
          t("card.localAccountMismatch", {
            local: preview.matchedAccountLabel ?? localName,
            uid: preview.uidMasked,
            target: displayLabel,
            tool: toolMeta.name,
          }),
          "warning"
        );
        return;
      }

      // 本机账号尚未导入：引导用户直接把它添加为 Qwitch 账号
      setLocalPreview(preview);
      setConfirmImportLocalOpen(true);
    } finally {
      setAssociating(false);
    }
  };

  const hasCustomAlias = Boolean(
    account.accountName && account.accountName !== account.label
  );

  const handleSaveRename = async () => {
    if (renaming) return;
    const trimmed = labelDraft.trim();
    if ((!trimmed && hasCustomAlias) || (trimmed && trimmed !== account.label)) {
      setRenaming(true);
      try {
        await renameAccount(account.id, trimmed);
      } finally {
        setRenaming(false);
      }
    }
    setEditingLabel(false);
  };

  const handleRestoreOriginalName = async () => {
    if (renaming) return;
    setRenaming(true);
    try {
      await renameAccount(account.id, "");
    } finally {
      setRenaming(false);
      setEditingLabel(false);
    }
  };

  /**
   * 双击卡片打开详情抽屉。
   *
   * 与台账列表视图（AccountLedger）保持同一手势：列表行双击开详情，
   * 卡片视图此前只能走「更多」菜单，导致用户切换视图后同一个操作凭空消失。
   *
   * 必须过滤掉落在内部交互元素上的双击：双击「查额」按钮会连发两次请求，
   * 双击「更多」菜单会误开抽屉。只有落在卡片内容区（图标/名称/额度区）
   * 的双击才应触发。
   */
  const handleCardDoubleClick = (e: React.MouseEvent<HTMLDivElement>) => {
    if (!onOpenDetail) return;
    const target = e.target as HTMLElement | null;
    if (
      target?.closest(
        'button, a, input, select, textarea, [role="button"], [role="tab"], [role="menuitem"]'
      )
    ) {
      return;
    }
    onOpenDetail(account);
  };

  return (
    <>
      <div
        id={`account-${account.id}`}
        data-account-card
        onDoubleClick={handleCardDoubleClick}
        className={`group surface-card surface-interactive flex h-full flex-col p-3.5 ${
          account.isActiveOnClient
            ? // 「已挂载到当前客户端」是本产品最重要的一条状态：品牌色描边 + 品牌色投影，
              //   让它在卡片网格里一眼可辨；hover 时保持品牌描边（否则 .surface-interactive
              //   的中性描边会把品牌信号盖掉）。
              "border-brand-500/35 ring-1 ring-brand-500/20 shadow-[0_2px_12px_-2px_rgba(5,150,105,0.16)] hover:border-brand-500/50 dark:border-brand-400/30 dark:ring-brand-400/20 dark:hover:border-brand-400/45"
            : isDisabled
              ? "bg-zinc-50/70 opacity-80 dark:bg-white/[0.02]"
              : ""
        } ${highlighted ? "account-focus" : ""}`}
      >
        {/* flex-1：让底部操作条靠 mt-auto 沉到卡片底部，
            否则同一行里额度条长短不一会让操作条上下跳动。 */}
        <div className="flex flex-1 flex-col">
          <div className="flex items-start justify-between gap-2">
            <div className="flex min-w-0 flex-1 items-center gap-2.5">
              <ToolBrandIcon toolId={account.toolId} size="md" decorative />
              <div className="min-w-0 flex-1">
                {editingLabel ? (
                  <div className="mt-1 flex items-center gap-1">
                    <input
                      type="text"
                      value={labelDraft}
                      disabled={renaming}
                      onChange={(e) => setLabelDraft(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") {
                          e.preventDefault();
                          void handleSaveRename();
                        } else if (e.key === "Escape") {
                          setLabelDraft(account.label);
                          setEditingLabel(false);
                        }
                      }}
                      placeholder={
                        account.accountName
                          ? t("card.editAliasPlaceholder", { name: account.accountName })
                          : t("card.editAliasPlaceholderSimple")
                      }
                      aria-label={t("card.editAlias")}
                      autoFocus
                      className="field-input min-w-0 flex-1 py-0.5 font-medium"
                    />
                    <button
                      type="button"
                      disabled={renaming}
                      onClick={() => void handleSaveRename()}
                      aria-label={t("card.saveAliasAria")}
                      className="btn btn-icon btn-primary"
                    >
                      {renaming ? (
                        <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                      ) : (
                        <Check className="h-3.5 w-3.5" aria-hidden="true" />
                      )}
                    </button>
                    {hasCustomAlias && (
                      <button
                        type="button"
                        disabled={renaming}
                        onClick={() => void handleRestoreOriginalName()}
                        title={t("card.restoreAliasTitle", { name: account.accountName ?? "" })}
                        aria-label={t("card.restoreAliasAria")}
                        className="btn btn-icon btn-secondary"
                      >
                        <RotateCcw className="h-3.5 w-3.5" aria-hidden="true" />
                      </button>
                    )}
                    <button
                      type="button"
                      disabled={renaming}
                      onClick={() => {
                        setLabelDraft(account.label);
                        setEditingLabel(false);
                      }}
                      aria-label={t("card.cancelRenameAria")}
                      className="btn btn-icon btn-secondary"
                    >
                      <X className="h-3.5 w-3.5" aria-hidden="true" />
                    </button>
                  </div>
                ) : (
                  <div className="flex min-w-0 items-center gap-1.5">
                    <h3 className="section-title truncate">
                      {displayLabel}
                    </h3>

                    {hasCustomAlias && (
                      <span
                        title={t("card.aliasBadgeTitle", { name: account.accountName ?? "" })}
                        className="badge badge-neutral shrink-0"
                      >
                        {t("card.aliasBadge")}
                      </span>
                    )}
                    <button
                      type="button"
                      onClick={() => {
                        setLabelDraft(account.label);
                        setEditingLabel(true);
                      }}
                      title={t("card.editAlias")}
                      aria-label={t("card.editAliasAria", { label: displayLabel })}
                      className="shrink-0 rounded p-1 text-zinc-400 opacity-0 transition-colors hover:bg-zinc-100 hover:text-zinc-800 active:bg-zinc-200 group-hover:opacity-100 focus-visible:opacity-100 dark:text-zinc-500 dark:hover:bg-zinc-800 dark:hover:text-zinc-100 dark:active:bg-zinc-700 max-[1023px]:opacity-100"
                    >
                      <Pencil className="h-3.5 w-3.5" aria-hidden="true" />
                    </button>
                    {/* 详情入口：与「双击卡片开详情」互为补充。
                        双击是快捷手势但不可发现，hover 显形的按钮让功能本身可见——
                        与右侧「更多」菜单里的「详情」是同一条路径。 */}
                    {onOpenDetail && (
                      <button
                        type="button"
                        onClick={() => onOpenDetail(account)}
                        title={t("card.menuDetail")}
                        aria-label={t("card.menuDetail")}
                        className="shrink-0 rounded p-1 text-zinc-400 opacity-0 transition-colors hover:bg-zinc-100 hover:text-zinc-800 active:bg-zinc-200 group-hover:opacity-100 focus-visible:opacity-100 dark:text-zinc-500 dark:hover:bg-zinc-800 dark:hover:text-zinc-100 dark:active:bg-zinc-700 max-[1023px]:opacity-100"
                      >
                        <PanelRightOpen className="h-3.5 w-3.5" aria-hidden="true" />
                      </button>
                    )}
                  </div>
                )}

                <div className="flex min-w-0 items-center gap-1.5">
                <p
                  title={[account.uidMasked, account.emailMasked].filter(Boolean).join(" · ")}
                  className="truncate font-mono text-label-xs text-zinc-500 dark:text-zinc-400"
                >
                  {hasCustomAlias ? `${account.accountName} · ` : ""}
                  {account.uidMasked}
                  {account.emailMasked ? ` · ${account.emailMasked}` : ""}
                  {account.deviceIdMasked && (
                    <span
                      className={`inline-flex items-center gap-0.5 ${
                        account.deviceType === "win" ? "text-sky-700 dark:text-sky-300" : ""
                      }`}
                      title={t("card.deviceIdentityTitle", {
                        device: account.deviceIdMasked,
                        suffix: account.deviceType ? ` · ${account.deviceType}` : "",
                      })}
                    >
                      {" · "}
                      <Cpu className="h-2.5 w-2.5" aria-hidden="true" />
                      {account.deviceIdMasked}
                    </span>
                  )}
                </p>
                {account.latestQuota?.planName && (
                  <span
                    title={t("card.planTitle", {
                      plan: localizeBackendError(account.latestQuota.planName),
                    })}
                    className="shrink-0 text-label-xs font-medium whitespace-nowrap text-zinc-500 dark:text-zinc-400"
                  >
                    · {localizeBackendError(account.latestQuota.planName)}
                  </span>
                )}
                </div>
              </div>
            </div>

            <div className="flex shrink-0 flex-col items-end gap-1">
              <AccountStatusBadge
                status={account.status}
                missingApiToken={missingApiToken}
                missingLocalSnapshot={missingLocalSnapshot}
                hideHealthy
              />
              {canClaim && !missingApiToken && (
                <ClaimStatusBadge status={effectiveClaimStatus} />
              )}
            </div>
          </div>

          <div className="mt-3 flex flex-col space-y-2">
            {missingApiToken ? (
              <div className="tone-warn flex flex-col gap-2 rounded-lg border border-amber-500/25 px-3 py-2.5">
                <div className="flex items-start gap-1.5">
                  <AlertCircle
                    className="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400"
                    aria-hidden="true"
                  />
                  <span className="leading-snug">
                    {t("card.missingAuthHint")}
                  </span>
                </div>
                <div className="flex flex-wrap items-center gap-1.5">
                  <button
                    type="button"
                    disabled={oauthLaunching}
                    onClick={() => void handleDirectOAuth()}
                    className="btn btn-sm btn-warn gap-1 whitespace-nowrap disabled:opacity-50"
                  >
                    <Globe className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                    {oauthLaunching ? t("card.authorizing") : t("card.onlineAuth")}
                  </button>
                  {onOpenBindModal && (
                    <button
                      type="button"
                      onClick={() => onOpenBindModal(account, "token_paste")}
                      className="btn btn-sm btn-secondary shrink-0 gap-1 whitespace-nowrap"
                    >
                      <ClipboardPaste className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                      {t("card.pasteCred")}
                    </button>
                  )}
                </div>
              </div>
            ) : primaryBucket ? (
              <>
                <div>
                  {(() => {
                    const isQoderClaimed =
                      isQoderClaimBucket && effectiveClaimStatus === "claimed";
                    const isQoderAvailable =
                      isQoderClaimBucket && effectiveClaimStatus === "available";
                    const isQoderPendingVerify =
                      isQoderClaimBucket && !isQoderClaimed && !isQoderAvailable;
                    const pct = isQoderClaimed
                      ? 100
                      : isQoderPendingVerify
                        ? 0
                        : primaryBucket.total > 0
                          ? Math.min(
                              100,
                              Math.round((primaryBucket.remaining / primaryBucket.total) * 100)
                            )
                          : 0;
                    const pctBadge = isQoderClaimed
                      ? "badge-success"
                      : isQoderPendingVerify
                        ? "badge-neutral"
                        : pct <= 15
                          ? "badge-danger"
                          : pct <= 35
                            ? "badge-warn"
                            : "badge-neutral";
                    // 百分比读数与水位条同源：色相来自语义槽位（.tone-* 的同一组色阶），
                    // 保证「条的颜色」和「数字的颜色」永远说的是同一件事。
                    const pctTextClass = isQoderClaimed
                      ? "text-emerald-800 dark:text-emerald-300"
                      : pct <= 15
                        ? "text-rose-800 dark:text-rose-300"
                        : pct <= 35
                          ? "text-amber-800 dark:text-amber-300"
                          : "text-zinc-500 dark:text-zinc-400";

                    const badgeText = isQoderClaimed
                      ? t("card.qoderClaimed")
                      : isQoderPendingVerify
                        ? t("card.qoderPending")
                        : isQoderClaimBucket
                          ? t("card.qoderAvailable")
                          : t("card.remainingPct", { pct });

                    return (
                      <>
                        <div className="mb-1.5 flex items-center justify-between gap-2 text-meta">
                          <div className="flex min-w-0 items-center gap-1.5">
                            <span
                              className="truncate font-medium text-zinc-600 dark:text-zinc-400"
                              title={
                                isPercentBucket
                                  ? t("card.percentOnlyHint")
                                  : undefined
                              }
                            >
                              {localizeBackendError(primaryBucket.label)}
                            </span>
                            {isQoderClaimBucket && (
                              <span
                                className={`badge shrink-0 whitespace-nowrap ${pctBadge}`}
                              >
                                {badgeText}
                              </span>
                            )}
                          </div>
                          <span className="shrink-0 whitespace-nowrap font-medium tabular-nums text-zinc-900 dark:text-zinc-100">
                            {isQoderClaimBucket ? (
                              <>
                                {formatQuotaNumber(primaryBucket.remaining)}{" "}
                                {localizedQuotaUnit(primaryBucket.unit, t)}
                              </>
                            ) : isPercentBucket ? (
                              // 百分比桶的 total 恒为 100，再把「剩余 / 总量」原样打出来
                              // 只会得到「100 / 100 %」这种没有信息量的读数，直接给百分比。
                              <>
                                {t("card.remainingPct", { pct })}
                                <span className="ml-1 font-normal text-zinc-500 dark:text-zinc-400">
                                  · {t("card.usedPct", { pct: Math.max(0, 100 - pct) })}
                                </span>
                              </>
                            ) : isBalanceOnlyBucket ? (
                              // 只有剩余值：不拼「/ 总量」，也不给百分比，避免假读数
                              <>
                                {formatQuotaNumber(primaryBucket.remaining)}{" "}
                                {localizedQuotaUnit(primaryBucket.unit, t)}
                              </>
                            ) : (
                              <>
                                {formatQuotaNumber(primaryBucket.remaining)} /{" "}
                                {formatQuotaNumber(primaryBucket.total)}{" "}
                                {localizedQuotaUnit(primaryBucket.unit, t)}
                                <span className={`ml-1 font-semibold ${pctTextClass}`}>
                                  · {pct}%
                                </span>
                              </>
                            )}
                          </span>
                        </div>
                        {!isBalanceOnlyBucket && (
                          <div
                            role="progressbar"
                            aria-label={`${displayLabel} ${localizeBackendError(primaryBucket.label)}`}
                            aria-valuenow={pct}
                            aria-valuemin={0}
                            aria-valuemax={100}
                            className="meter"
                          >
                            <div
                              className="meter-fill"
                              data-tone={
                                isQoderClaimed
                                  ? "success"
                                  : isQoderPendingVerify
                                    ? "muted"
                                    : pct <= 15
                                      ? "critical"
                                      : pct <= 35
                                        ? "low"
                                        : undefined
                              }
                              style={{ transform: `scaleX(${Math.max(0, Math.min(100, pct)) / 100})` }}
                            />
                          </div>
                        )}
                      </>
                    );
                  })()}
                </div>

                {secondaryBuckets.map((bucket) => (
                  <div
                    key={bucket.key}
                    className="flex items-center justify-between gap-2 rounded-lg bg-zinc-100/65 px-3 py-1.5 text-meta dark:bg-white/[0.04]"
                  >
                    <span className="truncate text-zinc-600 dark:text-zinc-400">
                      {localizeBackendError(bucket.label)}
                    </span>
                    <span className="shrink-0 whitespace-nowrap font-medium tabular-nums text-zinc-800 dark:text-zinc-200">
                      {formatQuotaNumber(bucket.remaining)}{" "}
                      {localizedQuotaUnit(bucket.unit, t)}
                    </span>
                  </div>
                ))}
              </>
            ) : (
              <div className="rounded-lg border border-dashed border-zinc-900/[0.09] bg-zinc-50/60 px-3 py-3 text-center text-meta text-zinc-500 dark:border-white/[0.09] dark:bg-white/[0.02] dark:text-zinc-400">
                {account.latestQuota
                  ? account.latestQuota.claimStatus === "unsupported" &&
                    adapter?.capabilities.supportsDailyClaim
                    ? t("card.noClaimCampaign")
                    : t("card.noSubBuckets")
                  : t("card.noQuotaSnapshot")}
              </div>
            )}
          </div>

          <div className="mt-2.5 flex flex-wrap items-center justify-between gap-x-2 gap-y-1 text-meta text-zinc-500 dark:text-zinc-400">
            <div className="flex min-w-0 flex-wrap items-center gap-2">
              {needsRecovery ? (
                <span className="inline-flex shrink-0 whitespace-nowrap items-center gap-1 font-medium text-amber-800 dark:text-amber-300">
                  <AlertCircle className="h-3.5 w-3.5" aria-hidden="true" />
                  {account.status === "expired" ? t("card.expiredOnline") : t("card.riskPaused")}
                </span>
              ) : isDisabled ? (
                <span className="inline-flex shrink-0 whitespace-nowrap items-center gap-1 font-medium text-zinc-600 dark:text-zinc-400">
                  <PauseCircle className="h-3.5 w-3.5" aria-hidden="true" />
                  {t("card.disabledSkip")}
                </span>
              ) : (
                <span
                  className="inline-flex shrink-0 items-center gap-1 text-label-xs text-zinc-400 dark:text-zinc-500"
                  title={t("card.capTitle")}
                >
                  <Check className="h-3.5 w-3.5 text-emerald-600/75 dark:text-emerald-400/75" aria-hidden="true" />
                  {(() => {
                    const caps = [
                      !missingLocalSnapshot && canSwitch ? t("card.capSwitch") : null,
                      !missingApiToken && canQuery ? t("card.capQuery") : null,
                      !missingApiToken && canClaim ? t("card.capClaim") : null,
                    ].filter(Boolean);
                    return caps.length ? t("card.capReady", { caps: caps.join(" · ") }) : t("card.ready");
                  })()}
                </span>
              )}
              {!needsRecovery && !isDisabled && !missingApiToken && account.renewalMode && (
                (() => {
                  const modeLabel =
                    account.renewalMode === "auto_refresh"
                      ? t("card.renewalAuto")
                      : account.renewalMode === "cookie_keepalive"
                        ? t("card.renewalCookie")
                        : account.renewalMode === "client_sync"
                          ? t("card.renewalClient")
                          : null;
                  if (!modeLabel) return null;
                  const expTitle = account.credentialExpiresAt
                    ? t("card.renewalExpires", { time: formatDateTime(account.credentialExpiresAt) })
                    : modeLabel;
                  return (
                    <span
                      title={expTitle}
                      className="inline-flex items-center gap-1 text-label-xs font-medium text-zinc-500 dark:text-zinc-400"
                    >
                      <span aria-hidden="true">·</span>
                      <span>{modeLabel}</span>
                    </span>
                  );
                })()
              )}
            </div>
            <span
              className={`inline-flex shrink-0 whitespace-nowrap items-center gap-1 tabular-nums ${
                quotaStale ? "text-amber-700 dark:text-amber-300" : ""
              }`}
              title={
                quotaStale
                  ? t("card.staleTitle")
                  : t("card.syncTitle")
              }
            >
              <Clock className="h-3.5 w-3.5" aria-hidden="true" />
              {syncLabel}
              {quotaStale && <span className="font-medium">{t("card.staleSuffix")}</span>}
            </span>
          </div>
        </div>

        <div className="mt-auto flex flex-wrap items-center justify-between gap-2 border-t border-zinc-900/[0.05] pt-2.5 dark:border-white/[0.06]">
          <div className="flex flex-wrap items-center gap-1.5">
            {needsRecovery ? (
              <>
                {clientManagedCredential && (
                  <button
                    type="button"
                    disabled={launchingClient}
                    onClick={() => void handleLaunchClient()}
                    title={t("card.clientManagedHint")}
                    className="btn btn-sm gap-1 whitespace-nowrap tone-warn tone-interactive transition disabled:opacity-50"
                  >
                    <ExternalLink className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                    {launchingClient ? t("card.launching") : t("card.openClient")}
                  </button>
                )}
                <button
                  type="button"
                  disabled={oauthLaunching}
                  onClick={() => void handleDirectOAuth()}
                  className="btn btn-sm gap-1 whitespace-nowrap tone-warn tone-interactive transition disabled:opacity-50"
                >
                  <Globe className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  {oauthLaunching ? t("card.authorizing") : t("card.reauth")}
                </button>
                {onOpenBindModal && (
                  <button
                    type="button"
                    onClick={() => onOpenBindModal(account, "token_paste")}
                    title={t("card.pasteCred")}
                    aria-label={`${t("card.pasteCred")} ${displayLabel}`}
                    className="btn btn-icon btn-secondary shrink-0"
                  >
                    <ClipboardPaste className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                )}
                <button
                  type="button"
                  disabled={recovering || isBatchRunning}
                  onClick={() => void handleRecover()}
                  title={recovering ? t("card.recovering") : t("card.retryRecover")}
                  aria-label={recovering ? t("card.recovering") : `${t("card.retryRecover")} ${displayLabel}`}
                  className="btn btn-icon btn-secondary shrink-0 disabled:cursor-not-allowed disabled:opacity-50"
                >
                  <RotateCcw
                    className={`h-3.5 w-3.5 ${recovering ? "animate-spin" : ""}`}
                    aria-hidden="true"
                  />
                </button>
              </>
            ) : missingApiToken ? null : (
              <>
                <button
                  type="button"
                  onClick={() => void handleRefresh()}
                  disabled={refreshing || isDisabled || isBatchRunning || !canQuery}
                  title={isDisabled ? t("card.switchDisabledTitle") : t("card.refreshQuota")}
                  className="group btn btn-sm btn-ghost gap-1 whitespace-nowrap text-zinc-600 hover:text-zinc-900 disabled:cursor-not-allowed disabled:opacity-45 dark:text-zinc-300 dark:hover:text-zinc-100"
                >
                  <RefreshCw
                    className={`h-3.5 w-3.5 shrink-0 transition-transform duration-200 ${
                      refreshing ? "animate-spin" : "group-hover:rotate-[24deg]"
                    }`}
                    aria-hidden="true"
                  />
                  {t("card.query")}
                </button>

                {canClaim &&
                  (effectiveClaimStatus === "available" ||
                    effectiveClaimStatus === "unknown") && (
                    <>
                      <button
                        type="button"
                        disabled={isBatchRunning || claimNeedsSnapshot}
                        title={
                          claimNeedsSnapshot
                            ? t("card.claimNeedsSnapshotTitle")
                            : isManualClaimTool
                              ? t("card.claimHttpFirstTitle")
                              : effectiveClaimStatus === "unknown"
                                ? t("card.claimVerifyTitle")
                                : t("card.claimTitle")
                        }
                        onClick={() =>
                          isManualClaimTool
                            ? handleDoubaoClaim()
                            : void claimDailyBatch([account.id])
                        }
                        className="btn btn-sm btn-sky-soft gap-1 whitespace-nowrap disabled:opacity-45"
                      >
                        <Sparkles className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                        {t("card.claim")}
                      </button>
                    </>
                  )}
              </>
            )}

            <OverflowMenu
              label={t("card.menuManage", { label: displayLabel })}
              items={[
                ...(onOpenDetail
                  ? [
                      {
                        label: t("card.menuDetail"),
                        icon: PanelRightOpen,
                        onSelect: () => onOpenDetail(account),
                      },
                    ]
                  : []),
                {
                  label: t("card.menuRename"),
                  icon: Pencil,
                  onSelect: () => {
                    setLabelDraft(account.label);
                    setEditingLabel(true);
                  },
                },
                {
                  label: isDisabled ? t("card.menuEnable") : t("card.menuDisable"),
                  icon: isDisabled ? PlayCircle : PauseCircle,
                  disabled: togglingStatus,
                  onSelect: async () => {
                    if (togglingStatus) return;
                    setTogglingStatus(true);
                    try {
                      await toggleAccountDisabled(account.id);
                    } finally {
                      setTogglingStatus(false);
                    }
                  },
                },
                {
                  label: t("card.menuDelete"),
                  icon: Trash2,
                  danger: true,
                  onSelect: () => setConfirmDeleteOpen(true),
                },
                ...(canSwitch &&
                !account.isActiveOnClient &&
                (account.toolId === "doubaowork" || account.toolId === "codearts")
                  ? [
                      {
                        label: t("card.menuCapture"),
                        icon: Link2,
                        disabled: associating,
                        onSelect: () => void handleAssociateLocal(),
                      },
                    ]
                  : []),
              ]}
            />
          </div>

          {missingLocalSnapshot ? (
            <button
              type="button"
              disabled={associating}
              onClick={() => void handleAssociateLocal()}
              className="btn btn-sm btn-secondary gap-1 whitespace-nowrap disabled:opacity-50"
            >
              <Link2 className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              {associating
                ? t("card.associating")
                : account.toolId === "qoder_cn"
                  ? t("card.captureSession")
                  : t("card.associateLocal")}
            </button>
          ) : (
            account.isActiveOnClient ? (
              // 「已挂载到当前客户端」是全站最重要的一个状态标记。
              // 这里用品牌形态语言的「互锁节点」：深色圆核 + 翡翠 45° 楔形，
              // 语义上正好对应「账号与本机客户端已互锁」，
              // 而不是又发明一种绿色圆点。
              // 楔形故意不做 overflow 裁剪：图腾的「错位」感正来自楔形
              // 偏移出圆核之外。
              <span className="inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap text-label-xs font-medium text-brand-700 dark:text-brand-300">
                <span className="qwt-node qwt-check-pop h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                {t("card.mountedOnClient")}
              </span>
            ) : (
              <button
                type="button"
                disabled={!canSwitch || isDisabled || isBatchRunning}
                title={isDisabled ? t("card.switchDisabledTitle") : undefined}
                onClick={() => requestColdSwitch(account)}
                className="btn btn-sm btn-brand-soft gap-1 whitespace-nowrap"
              >
                <ArrowLeftRight className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                {t("card.switchToClient")}
              </button>
            )
          )}
        </div>
      </div>

      <DoubaoManualClaimModal
        account={manualClaimOpen ? account : null}
        initialMessage={manualClaimMessage}
        onClose={() => {
          setManualClaimOpen(false);
          setManualClaimMessage(undefined);
        }}
      />

      <ConfirmDialog
        open={confirmDeleteOpen}
        title={t("card.deleteTitle", { label: displayLabel })}
        description={t("card.deleteDesc", { uid: account.uidMasked })}
        confirmLabel={t("card.deleteConfirm")}
        danger
        onCancel={() => setConfirmDeleteOpen(false)}
        onConfirm={async () => {
          setConfirmDeleteOpen(false);
          await deleteAccount(account.id);
        }}
      />

      <ConfirmDialog
        open={confirmImportLocalOpen && Boolean(localPreview)}
        title={t("card.mismatchTitle")}
        description={t("card.mismatchDesc", {
          tool: toolMeta.name,
          localName: localPreview?.displayName?.trim() || "—",
          localUid: localPreview?.uidMasked ?? "",
          label: displayLabel,
          uid: account.uidMasked,
        })}
        confirmLabel={t("card.mismatchConfirm")}
        onCancel={() => {
          setConfirmImportLocalOpen(false);
          setLocalPreview(null);
        }}
        onConfirm={async () => {
          setConfirmImportLocalOpen(false);
          setLocalPreview(null);
          try {
            await importAccount(account.toolId, "", "local_import");
          } catch {
            // 错误 Toast 已由 context 统一展示
          }
        }}
      />
    </>
  );
});
