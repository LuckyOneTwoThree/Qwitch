import type { ReactNode } from "react";
import {
  Download,
  KeyRound,
  Link2,
  Loader2,
  Lock,
  LogOut,
  Moon,
  PanelLeftClose,
  PanelLeftOpen,
  Power,
  Radio,
  ScrollText,
  Search,
  Settings,
  ShieldCheck,
  Sun,
} from "lucide-react";
import { QwitchLogo } from "../../components/ToolBrandIcon";
import { Tooltip } from "../../components/ui/Tooltip";
import { useOptionalLogs } from "../../context/QwitchContext";
import { useI18n } from "../../i18n";
import type { GatewayRuntimeState } from "../../types/pool";
import type { NavSection } from "./types";

export interface DashboardSidebarProps {
  collapsed: boolean;
  onExpand: () => void;
  onCollapse: () => void;
  /** macOS 的自绘标题栏需要为红绿灯预留拖拽区，其余平台不预留。 */
  reservesTrafficLightSpace: boolean;
  isWindows: boolean;
  onTitleBarMouseDown: (e: {
    button?: number;
    clientX?: number;
    clientY?: number;
    target: EventTarget | null;
  }) => void;
  onTitleBarDoubleClick: (e?: { target: EventTarget | null }) => void;

  nav: NavSection;
  isAccountSection: boolean;
  isApiAssetsSection: boolean;
  isInitializing: boolean;
  subscriptionCount: number;
  apiKeyCount: number;
  boundAgentCount: number;
  agentBindingCount: number;
  driftedAgentCount: number;
  traceCount: number;
  activeLogCount?: number;

  gateway: GatewayRuntimeState;
  gatewayBusy: boolean;
  onToggleGateway: () => void;

  updateAvailable: boolean;
  updateVersion: string;
  updateInstalling: boolean;
  updatePrimaryLabel: string;
  onRunUpdatePrimaryAction: () => void;

  theme: "light" | "dark";
  onToggleTheme: () => void;
  closeToTray: boolean;
  onRequestQuit: () => void;

  onOpenPalette: () => void;
  onNavigateAccounts: () => void;
  onNavigateApiAssets: () => void;
  onNavigateAgents: () => void;
  onNavigateRouting: () => void;
  onNavigateLogs: () => void;
  onNavigateSettings: () => void;
  quickstartSlot?: ReactNode;
}

/** 一级侧栏：固定入口 + 网关/更新/主题/退出底栏，展开与 56px 图标栏两种形态。 */
export function DashboardSidebar({
  collapsed,
  onExpand,
  onCollapse,
  reservesTrafficLightSpace,
  isWindows,
  onTitleBarMouseDown,
  onTitleBarDoubleClick,
  nav,
  isAccountSection,
  isApiAssetsSection,
  isInitializing,
  subscriptionCount,
  apiKeyCount,
  boundAgentCount,
  agentBindingCount,
  driftedAgentCount,
  traceCount,
  activeLogCount,
  gateway,
  gatewayBusy,
  onToggleGateway,
  updateAvailable,
  updateVersion,
  updateInstalling,
  updatePrimaryLabel,
  onRunUpdatePrimaryAction,
  theme,
  onToggleTheme,
  closeToTray,
  onRequestQuit,
  onOpenPalette,
  onNavigateAccounts,
  onNavigateApiAssets,
  onNavigateAgents,
  onNavigateRouting,
  onNavigateLogs,
  onNavigateSettings,
  quickstartSlot,
}: DashboardSidebarProps) {
  const { t } = useI18n();
  const optionalLogs = useOptionalLogs();
  const resolvedActiveLogCount = activeLogCount ?? optionalLogs?.logStats.activeCount ?? 0;

  return (
    <aside
      className={`relative flex h-full shrink-0 flex-col overflow-x-hidden bg-white/95 pb-3 pt-0 transition-[width,padding] duration-[200ms] ease-[var(--ease-out-fast)] dark:bg-[var(--surface-sidebar)] ${
        collapsed ? "w-[56px] px-2" : "w-52 px-2.5"
      }`}
    >
      {/* 竖向分割线：macOS 折叠态从红绿灯下方（y=40px）起笔，避免切穿红绿灯且不被 overflow-hidden 裁掉 */}
      <span
        aria-hidden="true"
        className={`pointer-events-none absolute right-0 z-10 w-px bg-zinc-200/60 dark:bg-white/[0.06] ${
          reservesTrafficLightSpace && collapsed ? "top-10 bottom-0" : "inset-y-0"
        }`}
      />
      {reservesTrafficLightSpace && (
        <div
          onMouseDown={onTitleBarMouseDown}
          onDoubleClick={onTitleBarDoubleClick}
          className={`h-10 shrink-0 ${collapsed ? "-mx-2" : "-mx-2.5"}`}
        />
      )}
      <div className="flex min-h-0 flex-1 flex-col justify-between">
        {/* 精简一级侧栏：固定 6 个核心入口，支持展开与 56px 图标栏切换 */}
        <div
          className={`min-h-0 flex-1 overflow-y-auto pb-2 ${
            collapsed ? "-mx-2 px-2" : ""
          }`}
        >
          {collapsed ? (
            <div className="mb-3 flex flex-col items-center gap-2 pt-0.5">
              <div
                onMouseDown={isWindows ? onTitleBarMouseDown : undefined}
                onDoubleClick={isWindows ? onTitleBarDoubleClick : undefined}
                className={isWindows ? "pt-2" : ""}
              >
                <QwitchLogo size="md" bare />
              </div>
              <Tooltip
                side="right"
                content={t("dashboard.expandSidebar")}
                shortcut={reservesTrafficLightSpace ? "⌘\\" : "Ctrl+\\"}
              >
                <button
                  type="button"
                  onClick={onExpand}
                  aria-label={t("dashboard.expandSidebar")}
                  className="btn-ghost flex h-8 w-8 items-center justify-center rounded-lg transition"
                >
                  <PanelLeftOpen className="h-4 w-4" aria-hidden="true" />
                </button>
              </Tooltip>
            </div>
          ) : (
            <div
              onMouseDown={isWindows ? onTitleBarMouseDown : undefined}
              onDoubleClick={isWindows ? onTitleBarDoubleClick : undefined}
              className={`mb-3 flex items-center justify-between gap-2 px-1.5 ${isWindows ? "pt-2.5" : ""}`}
            >
              <div className="flex min-w-0 items-center gap-2.5">
                <QwitchLogo size="md" />
                <div className="min-w-0">
                  <div className="text-section leading-tight font-bold tracking-tight text-zinc-950 dark:text-zinc-50">Qwitch</div>
                  <div className="truncate text-label-xs text-zinc-500 dark:text-zinc-400">
                    {t("dashboard.tagline")}
                  </div>
                </div>
              </div>
              <button
                type="button"
                onClick={onCollapse}
                title={`${t("dashboard.collapseSidebar")} (${reservesTrafficLightSpace ? "⌘\\" : "Ctrl+\\"})`}
                aria-label={t("dashboard.collapseSidebar")}
                className="btn-ghost flex h-7 w-7 shrink-0 items-center justify-center rounded-lg transition"
              >
                <PanelLeftClose className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            </div>
          )}

          {collapsed ? (
            <Tooltip
              side="right"
              content={t("dashboard.quickSearch")}
              shortcut={reservesTrafficLightSpace ? "⌘K" : "Ctrl K"}
            >
              <button
                type="button"
                onClick={onOpenPalette}
                aria-label={t("dashboard.openPaletteAria")}
                className="btn-ghost mx-auto mb-3 flex h-8 w-8 items-center justify-center rounded-lg transition"
              >
                <Search className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            </Tooltip>
          ) : (
            <button
              type="button"
              onClick={onOpenPalette}
              aria-label={t("dashboard.openPaletteAria")}
              className="mb-3.5 flex w-full items-center justify-between gap-2 rounded-lg bg-zinc-900/[0.04] px-2.5 py-1.5 text-xs text-zinc-500 ring-1 ring-transparent transition-[background-color,color,box-shadow] duration-150 hover:bg-zinc-900/[0.07] hover:text-zinc-800 dark:bg-white/[0.045] dark:text-zinc-400 dark:hover:bg-white/[0.08] dark:hover:text-zinc-200"
            >
              <span className="flex min-w-0 items-center gap-1.5">
                <Search className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span className="truncate">{t("dashboard.quickSearch")}</span>
              </span>
              <kbd className="shrink-0 rounded bg-white/80 px-1.5 py-0.5 font-mono text-label-xs leading-none text-zinc-400 shadow-2xs dark:bg-white/[0.08] dark:text-zinc-400">
                {reservesTrafficLightSpace ? "⌘K" : "Ctrl K"}
              </kbd>
            </button>
          )}

          <div>
            {!collapsed && (
              <div className="mb-1.5 px-1.5 text-label-xs font-semibold tracking-wider text-zinc-500 uppercase dark:text-zinc-400">
                {t("dashboard.groupWorkspace")}
              </div>
            )}
            <nav aria-label={t("dashboard.navMainAria")} className="space-y-1">
              <Tooltip
                disabled={!collapsed}
                side="right"
                content={t("dashboard.navSubscriptions")}
                subtitle={`${isInitializing ? "—" : subscriptionCount}`}
              >
                <button
                  type="button"
                  onClick={onNavigateAccounts}
                  aria-current={nav === "all" ? "page" : undefined}
                  aria-label={collapsed ? t("dashboard.navSubscriptions") : undefined}
                  className={`nav-item ${isAccountSection ? "nav-item-active" : ""} ${
                    collapsed ? "nav-item-rail" : ""
                  }`}
                >
                  {collapsed ? (
                    <ShieldCheck className="h-4 w-4 shrink-0" aria-hidden="true" />
                  ) : (
                    <>
                      <span className="flex min-w-0 items-center gap-2">
                        <ShieldCheck className="h-4 w-4 shrink-0" aria-hidden="true" />
                        <span className="truncate">{t("dashboard.navSubscriptions")}</span>
                      </span>
                      <span
                        className={`shrink-0 pr-0.5 text-xs tabular-nums ${
                          isAccountSection
                            ? "font-semibold text-brand-700 dark:text-brand-300"
                            : "text-zinc-400 dark:text-zinc-500"
                        }`}
                      >
                        {isInitializing ? "—" : subscriptionCount}
                      </span>
                    </>
                  )}
                </button>
              </Tooltip>

              <Tooltip
                disabled={!collapsed}
                side="right"
                content={t("dashboard.navApiAssets")}
                subtitle={`${isInitializing ? "—" : apiKeyCount}`}
              >
                <button
                  type="button"
                  onClick={onNavigateApiAssets}
                  aria-current={nav === "api_assets" ? "page" : undefined}
                  aria-label={collapsed ? t("dashboard.navApiAssets") : undefined}
                  className={`nav-item ${isApiAssetsSection ? "nav-item-active" : ""} ${
                    collapsed ? "nav-item-rail" : ""
                  }`}
                >
                  {collapsed ? (
                    <KeyRound className="h-4 w-4 shrink-0" aria-hidden="true" />
                  ) : (
                    <>
                      <span className="flex min-w-0 items-center gap-2">
                        <KeyRound className="h-4 w-4 shrink-0" aria-hidden="true" />
                        <span className="truncate">{t("dashboard.navApiAssets")}</span>
                      </span>
                      <span
                        className={`shrink-0 pr-0.5 text-xs tabular-nums ${
                          isApiAssetsSection
                            ? "font-semibold text-brand-700 dark:text-brand-300"
                            : "text-zinc-400 dark:text-zinc-500"
                        }`}
                      >
                        {isInitializing ? "—" : apiKeyCount}
                      </span>
                    </>
                  )}
                </button>
              </Tooltip>

              <Tooltip
                disabled={!collapsed}
                side="right"
                content={t("dashboard.navAgents")}
                subtitle={isInitializing ? "—" : `${boundAgentCount}/${agentBindingCount}`}
                statusDotClass={driftedAgentCount > 0 ? "bg-amber-500" : undefined}
              >
                <button
                  type="button"
                  onClick={onNavigateAgents}
                  aria-current={nav === "agents" || nav === "pools" ? "page" : undefined}
                  aria-label={collapsed ? t("dashboard.navAgents") : undefined}
                  className={`nav-item ${nav === "agents" || nav === "pools" ? "nav-item-active" : ""} ${
                    collapsed ? "nav-item-rail" : ""
                  }`}
                >
                  {collapsed ? (
                    <>
                      <Link2 className="h-4 w-4 shrink-0" aria-hidden="true" />
                      {driftedAgentCount > 0 && (
                        <span
                          aria-hidden="true"
                          className="absolute top-1.5 right-1.5 h-1.5 w-1.5 rounded-full bg-amber-500"
                        />
                      )}
                    </>
                  ) : (
                    <>
                      <span className="flex min-w-0 items-center gap-2">
                        <Link2 className="h-4 w-4 shrink-0" aria-hidden="true" />
                        <span className="truncate">{t("dashboard.navAgents")}</span>
                      </span>
                      <span className="flex shrink-0 items-center gap-1.5 pr-0.5 text-xs tabular-nums">
                        {driftedAgentCount > 0 && (
                          <span className="h-1.5 w-1.5 rounded-full bg-amber-500" aria-hidden="true" />
                        )}
                        <span
                          className={
                            driftedAgentCount > 0
                              ? "font-semibold text-amber-700 dark:text-amber-300"
                              : nav === "agents" || nav === "pools"
                                ? "font-semibold text-brand-700 dark:text-brand-300"
                                : "text-zinc-400 dark:text-zinc-500"
                          }
                        >
                          {isInitializing ? "—" : `${boundAgentCount}/${agentBindingCount}`}
                        </span>
                      </span>
                    </>
                  )}
                </button>
              </Tooltip>

              <Tooltip
                disabled={!collapsed}
                side="right"
                content={t("dashboard.navRouting")}
                subtitle={`${traceCount}`}
              >
                <button
                  type="button"
                  onClick={onNavigateRouting}
                  aria-current={nav === "routing" ? "page" : undefined}
                  aria-label={collapsed ? t("dashboard.navRouting") : undefined}
                  className={`nav-item ${nav === "routing" ? "nav-item-active" : ""} ${
                    collapsed ? "nav-item-rail" : ""
                  }`}
                >
                  {collapsed ? (
                    <Radio className="h-4 w-4 shrink-0" aria-hidden="true" />
                  ) : (
                    <>
                      <span className="flex min-w-0 items-center gap-2">
                        <Radio className="h-4 w-4 shrink-0" aria-hidden="true" />
                        <span className="truncate">{t("dashboard.navRouting")}</span>
                      </span>
                      <span
                        className={`shrink-0 pr-0.5 text-xs tabular-nums ${
                          nav === "routing"
                            ? "font-semibold text-brand-700 dark:text-brand-300"
                            : "text-zinc-400 dark:text-zinc-500"
                        }`}
                      >
                        {traceCount}
                      </span>
                    </>
                  )}
                </button>
              </Tooltip>
            </nav>
          </div>
        </div>
      </div>

      {quickstartSlot}

      <div className={collapsed ? "shrink-0 pt-1" : "shrink-0 pt-3"}>
        {collapsed ? (
          <div className="mx-2 mb-2 h-px bg-zinc-200/70 dark:bg-white/[0.06]" />
        ) : (
          <div className="mb-1.5 px-1.5 text-label-xs font-semibold tracking-wider text-zinc-500 uppercase dark:text-zinc-400">
            {t("dashboard.groupSystem")}
          </div>
        )}
        <nav aria-label={t("dashboard.navSystemAria")} className="space-y-1">
          <Tooltip
            disabled={!collapsed}
            side="right"
            content={t("dashboard.navLogs")}
            subtitle={`${resolvedActiveLogCount}`}
          >
            <button
              type="button"
              onClick={onNavigateLogs}
              aria-current={nav === "logs" ? "page" : undefined}
              aria-label={collapsed ? t("dashboard.navLogs") : undefined}
              className={`nav-item ${nav === "logs" ? "nav-item-active" : ""} ${
                collapsed ? "nav-item-rail" : ""
              }`}
            >
              {collapsed ? (
                <ScrollText className="h-4 w-4 shrink-0" aria-hidden="true" />
              ) : (
                <>
                  <span className="flex min-w-0 items-center gap-2">
                    <ScrollText className="h-4 w-4 shrink-0" aria-hidden="true" />
                    <span className="truncate">{t("dashboard.navLogs")}</span>
                  </span>
                  <span
                    className={`shrink-0 pr-0.5 text-xs tabular-nums ${
                      nav === "logs"
                        ? "font-semibold text-brand-700 dark:text-brand-300"
                        : "text-zinc-400 dark:text-zinc-500"
                    }`}
                  >
                    {resolvedActiveLogCount}
                  </span>
                </>
              )}
            </button>
          </Tooltip>

          <Tooltip
            disabled={!collapsed}
            side="right"
            content={t("dashboard.navSettings")}
            subtitle={
              updateAvailable
                ? `${t("update.found")} v${updateVersion}`
                : undefined
            }
            statusDotClass={updateAvailable ? "bg-brand-500" : undefined}
          >
            <button
              type="button"
              onClick={onNavigateSettings}
              aria-current={nav === "settings" ? "page" : undefined}
              aria-label={collapsed ? t("dashboard.navSettings") : undefined}
              className={`nav-item ${nav === "settings" ? "nav-item-active" : ""} ${
                collapsed ? "nav-item-rail" : ""
              }`}
            >
              {collapsed ? (
                <>
                  <Settings className="h-4 w-4 shrink-0" aria-hidden="true" />
                  {updateAvailable && (
                    <span
                      className="absolute top-1.5 right-1.5 h-1.5 w-1.5 rounded-full bg-brand-500"
                      title={`${t("update.found")} v${updateVersion}`}
                      aria-label={`${t("update.found")} v${updateVersion}`}
                    />
                  )}
                </>
              ) : (
                <>
                  <span className="flex min-w-0 items-center gap-2">
                    <Settings className="h-4 w-4 shrink-0" aria-hidden="true" />
                    <span className="truncate">{t("dashboard.navSettings")}</span>
                  </span>
                  {updateAvailable && (
                    <span
                      className="ml-auto h-1.5 w-1.5 shrink-0 rounded-full bg-brand-500"
                      title={`${t("update.found")} v${updateVersion}`}
                      aria-label={`${t("update.found")} v${updateVersion}`}
                    />
                  )}
                </>
              )}
            </button>
          </Tooltip>
        </nav>
      </div>

      <div className="mt-2 space-y-2 border-t border-zinc-200/60 pt-3 dark:border-white/[0.06]">
        {collapsed ? (
          <div className="flex flex-col items-center gap-1.5">
            <Tooltip
              side="right"
              content={gateway.running ? t("dashboard.gatewayRunning") : t("dashboard.gatewayStopped")}
              subtitle={`:${gateway.port}`}
              statusDotClass={gateway.running ? "dot-success" : "dot-muted"}
            >
              <button
                type="button"
                onClick={onToggleGateway}
                disabled={gatewayBusy}
                aria-busy={gatewayBusy}
                aria-label={gateway.running ? t("dashboard.stopGateway") : t("dashboard.startGateway")}
                className={`relative mx-auto flex h-9 w-9 items-center justify-center rounded-xl transition ${
                  gateway.running
                    ? "text-zinc-500 hover:bg-rose-500/15 hover:text-rose-600 dark:text-zinc-300 dark:hover:bg-rose-500/20 dark:hover:text-rose-300"
                    : "bg-brand-700 text-white shadow-sm hover:bg-brand-800 dark:bg-brand-400 dark:text-zinc-950 dark:hover:bg-brand-300"
                }`}
              >
                {gatewayBusy ? (
                  <Loader2 className="h-4 w-4 animate-spin" aria-hidden="true" />
                ) : (
                  <Power className="h-4 w-4" aria-hidden="true" />
                )}
                {gateway.running && (
                  <span
                    aria-hidden="true"
                    className="absolute top-1.5 right-1.5 h-1.5 w-1.5 rounded-full bg-emerald-500 ring-2 ring-white dark:ring-[#111216]"
                  />
                )}
              </button>
            </Tooltip>

            {updateAvailable && (
              <Tooltip
                side="right"
                content={`${t("dashboard.updateAvailableShort")} v${updateVersion}`}
                statusDotClass="bg-brand-500"
              >
                <button
                  type="button"
                  onClick={onRunUpdatePrimaryAction}
                  disabled={updateInstalling}
                  aria-label={updatePrimaryLabel}
                  className="relative mx-auto flex h-9 w-9 items-center justify-center rounded-xl tone-brand tone-interactive transition disabled:opacity-60"
                >
                  {updateInstalling ? (
                    <Loader2 className="h-4 w-4 animate-spin" aria-hidden="true" />
                  ) : (
                    <Download className="h-4 w-4" aria-hidden="true" />
                  )}
                  {!updateInstalling && (
                    <span
                      aria-hidden="true"
                      className="absolute top-1.5 right-1.5 h-1.5 w-1.5 rounded-full bg-brand-500 ring-2 ring-white dark:ring-[#111216]"
                    />
                  )}
                </button>
              </Tooltip>
            )}

            <Tooltip side="right" content={t("common.toggleTheme")}>
              <button
                type="button"
                onClick={onToggleTheme}
                aria-label={t("common.toggleThemeAria")}
                className="mx-auto flex h-9 w-9 items-center justify-center rounded-xl text-zinc-500 transition hover:bg-zinc-900/[0.05] hover:text-zinc-900 dark:text-zinc-400 dark:hover:bg-white/[0.06] dark:hover:text-zinc-100"
              >
                {theme === "dark" ? (
                  <Sun className="h-4 w-4" aria-hidden="true" />
                ) : (
                  <Moon className="h-4 w-4" aria-hidden="true" />
                )}
              </button>
            </Tooltip>
          </div>
        ) : (
          <>
            {/* 本地网关快捷启停控制：精密仪表盘形态（脉动指示灯 + 端口/Agent 遥测副标） */}
            <div className="flex items-center justify-between gap-2 rounded-xl border border-zinc-200/60 bg-zinc-900/[0.03] px-2.5 py-2 text-xs transition-colors hover:border-zinc-300/70 hover:bg-zinc-900/[0.05] dark:border-white/[0.06] dark:bg-white/[0.03] dark:hover:border-white/[0.1] dark:hover:bg-white/[0.055]">
              <button
                type="button"
                onClick={onNavigateAgents}
                className="flex min-w-0 items-center gap-2 text-left font-medium text-zinc-700 hover:text-zinc-950 dark:text-zinc-200 dark:hover:text-white"
              >
                <span
                  aria-hidden="true"
                  className={`h-2 w-2 shrink-0 rounded-full ${
                    gateway.running
                      ? "qwt-pulse-dot dot-success"
                      // 关闭态用「空心环」而不是灰色实心块：实心灰在这套系统里是
                      // 禁用控件的语言，容易被读成「这块坏了 / 不可点」；空心环是
                      // 仪表盘里「灯灭」的写法，和运行中的实心脉动点形成明确对照。
                      // 关闭态是每次启动的默认态，不能让它看起来像坏掉的占位符。
                      : "border-2 border-zinc-400 bg-transparent dark:border-zinc-500"
                  }`}
                />
                <span className="min-w-0">
                  {/* 状态文案保持正文对比度（不要用次级灰），否则关闭态会被读成禁用态 */}
                  <span className="block truncate leading-tight text-zinc-900 dark:text-zinc-100">
                    {gateway.running ? t("dashboard.gatewayRunning") : t("dashboard.gatewayStopped")}
                  </span>
                  {/* 侧栏只有一列宽：状态 + 端口足够，绑定数已在「Agent」卡片里展示，
                      再塞「· N Agent」既冗余又会被截成「Ag…」。 */}
                  <span className="mt-0.5 block truncate font-mono text-[10px] font-normal leading-none text-zinc-400 dark:text-zinc-500">
                    :{gateway.port}
                  </span>
                </span>
              </button>
              <button
                type="button"
                onClick={onToggleGateway}
                disabled={gatewayBusy}
                aria-busy={gatewayBusy}
                aria-label={gateway.running ? t("dashboard.stopGateway") : t("dashboard.startGateway")}
                className={`btn btn-xs shrink-0 ${
                  gateway.running
                    ? "bg-transparent text-zinc-500 hover:bg-rose-500/12 hover:text-rose-700 dark:text-zinc-400 dark:hover:bg-rose-500/18 dark:hover:text-rose-300"
                    : "btn-primary"
                }`}
              >
                {gatewayBusy ? (
                  <Loader2 className="h-3 w-3 shrink-0 animate-spin" aria-hidden="true" />
                ) : (
                  <Power className="h-3 w-3 shrink-0" aria-hidden="true" />
                )}
                {gatewayBusy
                  ? t("common.processing")
                  : gateway.running
                    ? t("dashboard.gatewayStop")
                    : t("dashboard.gatewayStart")}
              </button>
            </div>

            {/* 精简版本与加密库底栏 */}
            {updateAvailable ? (
              <div className="surface-card qwt-rail-active px-2.5 py-2 text-label-xs">
                <div className="flex items-center justify-between gap-1.5">
                  <button
                    type="button"
                    onClick={onNavigateSettings}
                    className="flex min-w-0 items-center gap-1.5 text-left font-medium text-zinc-800 transition-colors hover:text-brand-700 dark:text-zinc-200 dark:hover:text-brand-300"
                  >
                    <span
                      aria-hidden="true"
                      className="h-1.5 w-1.5 shrink-0 rounded-full bg-brand-500 dark:bg-brand-400"
                    />
                    <span className="truncate">{t("dashboard.updateAvailableShort")}</span>
                  </button>
                  <button
                    type="button"
                    onClick={onRunUpdatePrimaryAction}
                    disabled={updateInstalling}
                    title={updatePrimaryLabel}
                    aria-label={updatePrimaryLabel}
                    className="btn btn-xs btn-brand-soft shrink-0 gap-1 px-2 py-0.5 font-mono font-semibold disabled:opacity-60"
                  >
                    {updateInstalling ? (
                      <Loader2 className="h-2.5 w-2.5 animate-spin" aria-hidden="true" />
                    ) : (
                      <Download className="h-2.5 w-2.5" aria-hidden="true" />
                    )}
                    v{updateVersion}
                  </button>
                </div>
              </div>
            ) : null}

            <div className="flex items-center justify-between gap-2 px-1.5 text-label-xs text-zinc-500 dark:text-zinc-400">
              <span
                className="flex shrink-0 items-center gap-1 whitespace-nowrap"
                title={t("dashboard.encryptionLocalFirst", {
                  closeAction: closeToTray
                    ? t("dashboard.closeToTrayHide")
                    : t("dashboard.closeToTrayQuit"),
                })}
              >
                <Lock className="h-3 w-3 text-emerald-600 dark:text-emerald-400" aria-hidden="true" />
                <span className="font-mono">v{__APP_VERSION__}</span>
              </span>
              <div className="flex shrink-0 items-center gap-1">
                <button
                  type="button"
                  onClick={onToggleTheme}
                  title={t("common.toggleTheme")}
                  aria-label={t("common.toggleThemeAria")}
                  className="inline-flex h-6 w-6 items-center justify-center rounded-md text-zinc-500 transition hover:bg-zinc-100 hover:text-zinc-900 dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
                >
                  {theme === "dark" ? (
                    <Sun className="h-3.5 w-3.5" aria-hidden="true" />
                  ) : (
                    <Moon className="h-3.5 w-3.5" aria-hidden="true" />
                  )}
                </button>
                <span
                  aria-hidden="true"
                  className="mx-0.5 h-3 w-px bg-zinc-200/80 dark:bg-white/10"
                />
                <button
                  type="button"
                  onClick={onRequestQuit}
                  title={t("dashboard.quit")}
                  aria-label={t("dashboard.quit")}
                  className="inline-flex h-6 shrink-0 items-center gap-1 whitespace-nowrap rounded-md px-1.5 text-label-xs font-medium text-zinc-500 transition hover:bg-rose-500/10 hover:text-rose-600 dark:text-zinc-400 dark:hover:bg-rose-500/15 dark:hover:text-rose-300"
                >
                  <LogOut className="h-3 w-3 shrink-0" aria-hidden="true" />
                  {t("dashboard.quitShort")}
                </button>
              </div>
            </div>
          </>
        )}
      </div>
    </aside>
  );
}
