import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  RefreshCw,
  ShieldCheck,
  Compass,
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
  Check,
  Palette,
  FileText,
} from "lucide-react";
import { ExportBackupModal } from "../../components/backup/ExportBackupModal";
import { ImportBackupModal } from "../../components/backup/ImportBackupModal";
import { PluginCenterCard } from "../../components/plugins/PluginCenterCard";
import { capsuleToggleVisible } from "../../components/cockpit/cockpitApi";
import { SegmentedControl } from "../../components/ui/SegmentedControl";
import { useSlidingIndicator } from "../../components/ui/useSlidingIndicator";
import { useRovingTablist } from "../../components/ui/useRovingTablist";
import { useSceneEnter, useSceneExit } from "../../components/ui/gsap";
import { useI18n, type LocalePreference } from "../../i18n";

export type SettingsTabId = "general" | "automation" | "clients" | "plugins" | "about";
type SavingSectionKey = "jitter" | "logs" | "paths" | "plugins" | null;

/** 保存成功后的「已保存」提示停留时长（毫秒）。够读完一眼，又不至于变成常驻噪音。 */
const SAVED_FEEDBACK_MS = 2600;

/** 整个面板都属于「切换即写盘」的标签页：即时生效提示只在这里出现一次。 */
const INSTANT_EFFECT_TABS: ReadonlyArray<SettingsTabId> = ["general"];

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
import { useQwitch, useToastActions } from "../../context/QwitchContext";
import { UpdateCard } from "../../components/UpdateCard";
import { ConfirmDialog } from "../../components/ui/ConfirmDialog";
import { usePoolPrototype } from "../../context/usePoolPrototypeStore";
import { QwitchLogo, ToolBrandIcon } from "../../components/ToolBrandIcon";
import { resolveRunningState } from "../../domain/clientStatus";
import { usePluginCatalog } from "../../domain/pluginCatalog";
import { getToolBrandMeta, getVisibleTools } from "../../domain/toolRegistry";
import type { CSSProperties, Dispatch, ReactNode, SetStateAction } from "react";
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

/**
 * 开关本体。
 *
 * 滑块位移与按下反馈都走 transform（translate-x / scale-x），
 * 绝不改 width/left —— 那会逐帧触发布局重排，在 Windows WebView2 上是主要卡顿来源。
 */
function ToggleSwitch({
  id,
  checked,
  onChange,
  ariaLabel,
  disabled,
}: {
  id: string;
  checked: boolean;
  onChange: (next: boolean) => void;
  ariaLabel?: string;
  disabled?: boolean;
}) {
  return (
    <button
      id={id}
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={ariaLabel}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={`group relative mt-0.5 inline-flex h-5 w-9 shrink-0 cursor-pointer items-center rounded-full transition-colors duration-200 disabled:cursor-not-allowed disabled:opacity-45 ${
        checked
          ? "bg-brand-700 dark:bg-brand-400"
          : "bg-zinc-300 dark:bg-zinc-700"
      }`}
    >
      {/* 滑块按下时的「挤压」反馈用 scaleX 而非 width：
          改 width 会逐帧触发布局重排，而 transform 走合成层。 */}
      <span
        className={`inline-block h-4 w-4 origin-center transform rounded-full shadow-xs transition-transform duration-200 ease-[var(--ease-spring)] group-active:scale-x-[1.12] ${
          checked
            ? "translate-x-4 bg-white dark:bg-zinc-900"
            : "translate-x-0.5 bg-white dark:bg-zinc-200"
        }`}
      />
    </button>
  );
}

/** 设置行：左「标题 + 说明」，右控件。行内标签用 <label htmlFor> 与控件关联。 */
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
    <div className="settings-row">
      <label htmlFor={id} className="min-w-0 flex-1 cursor-pointer">
        <div className="card-title">{label}</div>
        <p className="mt-0.5 hint-text leading-snug">{description}</p>
      </label>
      <ToggleSwitch id={id} checked={checked} onChange={onChange} />
    </div>
  );
}

/** 带单位后缀的数字输入：单位贴在输入框右侧，读者不必猜 500 是毫秒还是条。 */
function NumberField({
  id,
  label,
  unit,
  value,
  min,
  max,
  onChange,
}: {
  id: string;
  label: string;
  unit: string;
  value: number;
  min: number;
  max: number;
  onChange: (next: number) => void;
}) {
  return (
    <div className="min-w-0">
      <label htmlFor={id} className="hint-text mb-1 block">
        {label}
      </label>
      <div className="relative">
        <input
          id={id}
          type="number"
          min={min}
          max={max}
          value={value}
          onChange={(e) => {
            const parsed = Number(e.target.value);
            onChange(
              Number.isFinite(parsed)
                ? Math.min(max, Math.max(0, Math.floor(parsed)))
                : 0
            );
          }}
          className="field-input w-full pr-11 tabular-nums"
        />
        <span className="pointer-events-none absolute right-2.5 top-1/2 -translate-y-1/2 text-label-xs text-zinc-400 dark:text-zinc-500">
          {unit}
        </span>
      </div>
    </div>
  );
}

/** 分组眉题：小字灰标题 + 一条延伸到底的分隔线（层级靠留白 + 1px 线表达）。 */
function GroupHeading({
  icon,
  tone,
  children,
}: {
  icon?: ReactNode;
  tone?: "default" | "danger";
  children: ReactNode;
}) {
  const danger = tone === "danger";
  return (
    <div className="flex items-center gap-2">
      {icon && (
        <span className={danger ? "text-rose-500" : "text-zinc-400 dark:text-zinc-500"}>
          {icon}
        </span>
      )}
      <span className={`eyebrow${danger ? " text-rose-700 dark:text-rose-300" : ""}`}>
        {children}
      </span>
      <span
        aria-hidden="true"
        className={`h-px flex-1 ${
          danger ? "bg-rose-500/25" : "bg-zinc-900/[0.07] dark:bg-white/[0.07]"
        }`}
      />
    </div>
  );
}

/** 设置卡片：标题 / 说明 / 右侧动作 + 若干设置行。 */
function SettingsCard({
  title,
  desc,
  action,
  children,
  tone,
}: {
  title?: string;
  desc?: string;
  action?: ReactNode;
  children?: ReactNode;
  tone?: "default" | "danger";
}) {
  const danger = tone === "danger";
  return (
    <section
      className={`surface-card p-5${
        danger ? " border-rose-500/25 dark:border-rose-400/25" : ""
      }`}
    >
      {(title || desc || action) && (
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="min-w-0 flex-1">
            {title && (
              <div
                className={`section-title${
                  danger ? " text-rose-700 dark:text-rose-300" : ""
                }`}
              >
                {title}
              </div>
            )}
            {desc && <p className="mt-1 hint-text leading-relaxed">{desc}</p>}
          </div>
          {action && (
            <div className="flex shrink-0 flex-wrap items-center justify-end gap-2">
              {action}
            </div>
          )}
        </div>
      )}
      {children}
    </section>
  );
}

/** 「未保存」徽标：短文案 + 完整说明放 title 里。 */
function UnsavedBadge() {
  const { t } = useI18n();
  return (
    <span className="badge badge-warn" title={t("common.unsavedChanges")}>
      {t("common.unsaved")}
    </span>
  );
}

/** 「已保存」反馈：保存成功后短暂出现，是持续反馈而不只是按钮换图标。 */
function SavedBadge({ visible }: { visible: boolean }) {
  const { t } = useI18n();
  if (!visible) return null;
  return (
    <span role="status" className="badge badge-success">
      <Check className="h-3 w-3" aria-hidden="true" />
      {t("common.saved")}
    </span>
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

/** Windows `canonicalize` 返回 `\\?\` 扩展长度前缀，仅用于内部比较，展示时剥掉。 */
function displayClientPath(path: string): string {
  return path.replace(/^\\\\\?\\/, "");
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
  const { showToast } = useToastActions();
  const { t, resolvedLocale } = useI18n();
  const [activeTab, setActiveTab] = useState<SettingsTabId>(initialTab ?? "general");
  // 展示中的面板与选中的标签分离：标签栏立即响应，内容按「先退后进」编排。
  const [displayTab, setDisplayTab] = useState<SettingsTabId>(activeTab);
  const [exportBackupOpen, setExportBackupOpen] = useState(false);
  const [importBackupOpen, setImportBackupOpen] = useState(false);
  /**
   * 插件中心的内部分栏。
   *
   * 此前这一页把「引导入口 / 插件列表 / 已注册适配器 / 外部信任」四块
   * 纵向堆叠，其中「已注册适配器」与插件列表里的出口插件是同一批条目
   * （getVisibleTools 的来源就是插件目录 + 适配器清单），只是少了开关，
   * 读者要在同一屏里看到同一个工具出现两次。四个区块叠起来把页面拉到
   * 很长，用户必须一路滚到底。
   *
   * 现在改为两个并列分栏：插件列表 / 外部信任。同屏只留一个面板，
   * 页面长度砍掉一半以上。
   */
  const [pluginSection, setPluginSection] = useState<"list" | "trust">("list");
  const [expandedPathIds, setExpandedPathIds] = useState<Set<string>>(() => new Set());
  const rootRef = useRef<HTMLDivElement | null>(null);
  const tabListRef = useRef<HTMLDivElement | null>(null);
  const tabIndicator = useSlidingIndicator(tabListRef, activeTab, resolvedLocale);
  const exitScene = useSceneExit(rootRef);
  const switchTokenRef = useRef(0);

  // 进场：仅在切换子标签时触发淡入，首次挂载由外层主视图统一过渡，避免双重动画。
  useSceneEnter(rootRef, [displayTab], "[data-scene-root]", { skipInitial: true });

  useEffect(() => {
    if (initialTab) {
      setActiveTab(initialTab);
      setDisplayTab(initialTab);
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
  const [savedKey, setSavedKey] = useState<SavingSectionKey>(null);
  const savedTimerRef = useRef<number | null>(null);
  const [restartConfirmOpen, setRestartConfirmOpen] = useState(false);
  const [pendingRestartAgents, setPendingRestartAgents] = useState<string[]>([]);
  const jitterDirty =
    jitterRangeMs[0] !== (appSettings.jitterMinMs ?? 1200) ||
    jitterRangeMs[1] !== (appSettings.jitterMaxMs ?? 3500);
  const logsDirty =
    logRetention.archiveAfterDays !== (appSettings.logArchiveAfterDays ?? 30) ||
    logRetention.maxActiveCount !== (appSettings.logMaxActiveCount ?? 2000);
  const pathsDirty = useMemo(() => {
    const saved = appSettings.customClientPaths ?? {};
    const draft = pathDrafts ?? {};
    const savedKeys = Object.keys(saved);
    const draftKeys = Object.keys(draft);
    if (savedKeys.length !== draftKeys.length) return true;
    return draftKeys.some((key) => (saved[key] ?? "") !== (draft[key] ?? ""));
  }, [appSettings.customClientPaths, pathDrafts]);
  const trustedPathEntries = useMemo(
    () =>
      Object.entries(appSettings.trustedClientPaths ?? {}).filter(([, trustedPath]) =>
        Boolean(trustedPath?.trim())
      ),
    [appSettings.trustedClientPaths]
  );
  const runningDesktopAgents = useMemo(
    () =>
      agentBindings.filter((b) => b.requiresRestartOnGatewayChange === true && b.running),
    [agentBindings]
  );
  const portBusy = portChecking || portApplying;

  /** 保存成功后的持续反馈：徽标出现，数秒后自动淡出。 */
  const markSaved = useCallback((key: SavingSectionKey) => {
    setSavedKey(key);
    if (savedTimerRef.current !== null) {
      window.clearTimeout(savedTimerRef.current);
    }
    savedTimerRef.current = window.setTimeout(() => {
      setSavedKey(null);
      savedTimerRef.current = null;
    }, SAVED_FEEDBACK_MS);
  }, []);

  useEffect(
    () => () => {
      if (savedTimerRef.current !== null) {
        window.clearTimeout(savedTimerRef.current);
      }
    },
    []
  );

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
  const activeTabDesc =
    settingsTabs.find((tab) => tab.id === activeTab)?.desc ?? "";

  /**
   * 标签切换编排：旧内容先淡出 → 换内容 → 新内容淡入。
   *
   * 用 token 丢弃过期的异步回调：用户连续快点时，只有最后一次切换会落地，
   * 不会出现「面板停在一个中间态」。
   */
  const selectTab = useCallback(
    (next: string) => {
      const target = next as SettingsTabId;
      setActiveTab(target);
      if (target === displayTab) return;
      const token = ++switchTokenRef.current;
      void exitScene().then(() => {
        if (token !== switchTokenRef.current) return;
        setDisplayTab(target);
      });
    },
    [displayTab, exitScene]
  );

  // 与 Agent 页共用同一套 roving tabindex 行为，避免两处实现分叉。
  const settingsRoving = useRovingTablist(
    SETTINGS_TAB_IDS,
    activeTab,
    selectTab,
    tabListRef
  );

  const showInstantEffect = INSTANT_EFFECT_TABS.includes(activeTab);

  return (
    <div data-view-root ref={rootRef} className="w-full">
      {/* 标签栏吸顶。
          刻意用「全出血 + 不透明底」而不是「半透明 + backdrop-blur」：
          吸顶条压在滚动内容之上时，毛玻璃会让 Chromium 每滚动一帧都重做
          一次背景采样 + 高斯模糊，而不透明底色在视觉上零损失
          （Windows WebView2 上这一处的开销最大）。

          top-[-12px] 不是随手写的：CSS 规定 sticky 的约束矩形是滚动容器
          **去掉自身 padding** 后的区域，`top-0` 实际会钉在内容盒顶端
          （main 的 padding-top 之下），于是
            ① 上方 12px 会漏出正在滚过的内容；
            ② 滚动开始时标签栏会相对原位整体下移 12px。
          用 -12px 把钉位拉回滚动容器的边框盒顶端，正好与 -mt-3 / pt-3
          抵消：未滚动与已吸顶两个状态下标签栏的 y 坐标完全一致。
          这里的 12px 与 main 的 `py-3` 强耦合，改动 main 内边距需同步这里。 */}
      <div className="sticky top-[-12px] z-20 -mx-4 -mt-3 bg-[var(--surface-canvas)] px-4 pt-3 pb-2">
        <nav
          aria-label={t("settings.navAria")}
          className="@container surface-card mx-auto flex w-full max-w-[880px] flex-wrap items-center justify-between gap-x-4 gap-y-2 p-1.5"
        >
        <div
          ref={tabListRef}
          role="tablist"
          aria-label={t("settings.tablistAria")}
          onKeyDown={settingsRoving.onKeyDown}
          className="relative flex flex-wrap items-center gap-1"
        >
          {/* 滑动指示器 = 品牌形态：品牌色底 + 右上 45° 错位切口。
              「切换」是本页最核心的语义，这里是全页唯一一次品牌赌注；
              切口用 clip-path（一次裁剪，不新增合成层）。 */}
          {tabIndicator.ready && (
            <span
              aria-hidden="true"
              className="slide-indicator qwt-cut-tr rounded-control bg-brand-700 dark:bg-brand-400"
              style={
                {
                  "--slide-w": `${tabIndicator.width}px`,
                  "--slide-x": `${tabIndicator.left}px`,
                } as CSSProperties
              }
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
                aria-controls={`settings-panel-${tab.id}`}
                tabIndex={settingsRoving.tabIndexFor(tab.id)}
                onClick={() => selectTab(tab.id)}
                className={`relative z-[1] inline-flex items-center gap-1.5 rounded-control px-3 py-1.5 text-xs font-medium transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-brand-500 dark:focus-visible:outline-brand-400 ${
                  selected
                    ? "font-semibold text-white dark:text-zinc-950"
                    : "text-zinc-500 hover:text-zinc-900 dark:text-zinc-400 dark:hover:text-zinc-100"
                }`}
              >
                <span>{tab.label}</span>
                {tab.id === "clients" && runningClientsCount > 0 && (
                  <span
                    aria-hidden="true"
                    className={`h-1.5 w-1.5 rounded-full ${
                      selected ? "bg-white/90" : "dot-success"
                    }`}
                  />
                )}
              </button>
            );
          })}
        </div>
        <div className="flex min-w-0 items-center gap-2">
          {showInstantEffect && (
            <span className="badge badge-neutral shrink-0">
              {t("common.instantEffect")}
            </span>
          )}
          {/* 说明文字的显隐跟随「标签栏自身宽度」，而不是某个祖先容器的宽度：
              原来的 @xl:inline 解析的是 Dashboard 外壳那个 @container（≈840px），
              与本页 880px 内容列毫无关系；一旦外壳没有容器祖先，规则永不命中，
              说明文字就永久消失。这里把标签栏本身设为容器，用 @min-[560px]
              跟随内容列宽度：主窗口 860×580 时内容列 ≈608px、1080×740 时 ≈828px，
              两者都命中；再窄则折叠而不是溢出。 */}
          <span className="hidden text-label-xs text-zinc-500 @min-[560px]:inline dark:text-zinc-400">
            {activeTabDesc}
          </span>
        </div>
        </nav>
      </div>

      {/* 限宽居中：宽屏下标签与右侧控件原本相距 1100px+，视线要横跨整个窗口才能配对。
          880px 是「标签 + 说明 + 控件」三者在一次注视内可读的上限。
          面板列与上面的标签栏共用同一个 max-w，居中对齐。 */}
      <div className="mx-auto w-full max-w-[880px]">
        <div className="mt-4">
        {displayTab === "general" && (
          <div
            role="tabpanel"
            id="settings-panel-general"
            aria-labelledby="settings-tab-general"
            data-scene-root
            aria-hidden={activeTab === displayTab ? undefined : true}
            className="space-y-5"
          >
            <section className="space-y-2">
              <GroupHeading icon={<Palette className="h-3.5 w-3.5" aria-hidden="true" />}>
                {t("settings.group.general")}
              </GroupHeading>
              <SettingsCard>
                <div className="settings-rows mt-0 border-t-0">
                  <div className="settings-row flex-wrap">
                    <div className="min-w-0 flex-1">
                      <div className="card-title">{t("settings.general.themeTitle")}</div>
                      <p className="mt-0.5 hint-text">{t("settings.general.themeDesc")}</p>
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
                  <div className="settings-row flex-wrap">
                    <div className="min-w-0 flex-1">
                      <div className="card-title">{t("settings.general.languageTitle")}</div>
                      <p className="mt-0.5 hint-text">{t("settings.general.languageDesc")}</p>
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
              </SettingsCard>
            </section>

            <section className="space-y-2">
              <GroupHeading
                icon={<AppWindow className="h-3.5 w-3.5" aria-hidden="true" />}
              >
                {t("settings.group.runtime")}
              </GroupHeading>
              <SettingsCard
                title={t("settings.general.title")}
                desc={t("settings.general.desc")}
              >
                <div className="settings-rows">
                  <SettingToggleRow
                    id="qwitch-close-to-tray"
                    label={t("settings.general.closeToTrayLabel")}
                    description={t("settings.general.closeToTrayDesc")}
                    checked={appSettings.closeToTray !== false}
                    onChange={(next) => void saveAppSettings({ closeToTray: next })}
                  />
                  <div className="settings-row">
                    <label
                      htmlFor="qwitch-launch-at-login"
                      className="min-w-0 flex-1 cursor-pointer"
                    >
                      <div className="card-title">
                        {t("settings.general.launchAtLoginLabel")}
                      </div>
                      <p className="mt-0.5 hint-text leading-snug">
                        {autoStartDescription}
                      </p>
                      {appSettings.launchAtLogin && appSettings.launchAtLoginWarning && (
                        <p
                          role="status"
                          className="mt-1.5 flex items-start gap-1.5 text-label-xs leading-relaxed text-amber-700 dark:text-amber-300"
                        >
                          <AlertTriangle
                            className="mt-px h-3.5 w-3.5 shrink-0"
                            aria-hidden="true"
                          />
                          <span>{appSettings.launchAtLoginWarning}</span>
                        </p>
                      )}
                    </label>
                    <ToggleSwitch
                      id="qwitch-launch-at-login"
                      checked={Boolean(appSettings.launchAtLogin)}
                      onChange={(next) =>
                        void saveAppSettings({ launchAtLogin: next })
                      }
                    />
                  </div>
                  <SettingToggleRow
                    id="qwitch-start-minimized"
                    label={t("settings.general.startMinimizedLabel")}
                    description={t("settings.general.startMinimizedDesc")}
                    checked={Boolean(appSettings.startMinimized)}
                    onChange={(next) => void saveAppSettings({ startMinimized: next })}
                  />
                </div>
              </SettingsCard>
            </section>

            <section className="space-y-2">
              <GroupHeading
                icon={<Archive className="h-3.5 w-3.5" aria-hidden="true" />}
              >
                {t("settings.group.backup")}
              </GroupHeading>
              <SettingsCard>
                <div className="settings-rows">
                  <div className="settings-row flex-wrap">
                    <div className="min-w-0 flex-1">
                      <div className="card-title">{t("backup.cardTitle")}</div>
                      <p className="mt-0.5 hint-text leading-relaxed">
                        {t("backup.cardDesc")}
                      </p>
                    </div>
                    <div className="flex shrink-0 flex-wrap items-center gap-2">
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
              </SettingsCard>
            </section>
          </div>
        )}

        {displayTab === "automation" && (
          <div
            role="tabpanel"
            id="settings-panel-automation"
            aria-labelledby="settings-tab-automation"
            data-scene-root
            aria-hidden={activeTab === displayTab ? undefined : true}
            className="space-y-5"
          >
            <section className="space-y-2">
              <GroupHeading icon={<Timer className="h-3.5 w-3.5" aria-hidden="true" />}>
                {t("settings.group.automation")}
              </GroupHeading>
              <SettingsCard
                title={t("settings.auto.title")}
                desc={t("settings.auto.desc")}
                action={
                  <span className="badge badge-neutral shrink-0">
                    {t("common.instantEffect")}
                  </span>
                }
              >
                <div className="settings-rows">
                  <SettingToggleRow
                    id="qwitch-auto-refresh-startup"
                    label={t("settings.auto.refreshStartupLabel")}
                    description={t("settings.auto.refreshStartupDesc")}
                    checked={Boolean(appSettings.autoRefreshOnStartup)}
                    onChange={(next) =>
                      void saveAppSettings({ autoRefreshOnStartup: next })
                    }
                  />
                  <div className="settings-row flex-wrap">
                    <div className="min-w-0 flex-1">
                      <div className="card-title">
                        {t("settings.auto.intervalTitle")}
                      </div>
                      <p className="mt-0.5 hint-text">
                        {t("settings.auto.intervalDesc")}
                      </p>
                    </div>
                    <div className="flex flex-wrap items-center justify-end gap-1">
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
                            className={`chip ${selected ? "chip-active" : ""}`}
                          >
                            {opt.label}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                </div>
              </SettingsCard>

              <SettingsCard
                title={t("settings.quotaAlert.title")}
                desc={t("settings.quotaAlert.desc")}
                action={
                  <span className="badge badge-neutral shrink-0">
                    {t("common.instantEffect")}
                  </span>
                }
              >
                <div className="settings-rows">
                  <SettingToggleRow
                    id="qwitch-quota-alert-enabled"
                    label={t("settings.quotaAlert.enabledLabel")}
                    description={t("settings.quotaAlert.enabledDesc")}
                    checked={Boolean(appSettings.quotaAlertEnabled)}
                    onChange={(next) =>
                      void saveAppSettings({ quotaAlertEnabled: next })
                    }
                  />
                  <div className="settings-row flex-wrap">
                    <div className="min-w-0 flex-1">
                      <div className="card-title">
                        {t("settings.quotaAlert.thresholdTitle")}
                      </div>
                      <p className="mt-0.5 hint-text">
                        {t("settings.quotaAlert.thresholdDesc")}
                      </p>
                    </div>
                    <div className="flex flex-wrap items-center justify-end gap-1">
                      {[10, 15, 20, 30, 40].map((pct) => {
                        const current = appSettings.quotaAlertThresholdPercent ?? 20;
                        const selected = current === pct;
                        return (
                          <button
                            key={pct}
                            type="button"
                            aria-pressed={selected}
                            onClick={() =>
                              void saveAppSettings({
                                quotaAlertThresholdPercent: pct,
                              })
                            }
                            className={`chip ${selected ? "chip-active" : ""}`}
                          >
                            {pct}%
                          </button>
                        );
                      })}
                    </div>
                  </div>
                  {Boolean(appSettings.quotaAlertEnabled) && (
                    <SettingToggleRow
                      id="qwitch-quota-recovery-alert-enabled"
                      label={t("settings.quotaAlert.recoveryLabel")}
                      description={t("settings.quotaAlert.recoveryDesc")}
                      checked={appSettings.quotaRecoveryAlertEnabled ?? true}
                      onChange={(next) =>
                        void saveAppSettings({ quotaRecoveryAlertEnabled: next })
                      }
                    />
                  )}
                </div>
              </SettingsCard>

              <SettingsCard
                title={t("settings.capsule.title")}
                desc={t("settings.capsule.desc")}
                action={
                  <span className="badge badge-neutral shrink-0">
                    {t("common.instantEffect")}
                  </span>
                }
              >
                <div className="settings-rows">
                  <SettingToggleRow
                    id="qwitch-capsule-enabled"
                    label={t("settings.capsule.enabledLabel")}
                    description={t("settings.capsule.enabledDesc")}
                    checked={Boolean(appSettings.capsuleEnabled)}
                    onChange={(next) =>
                      void saveAppSettings({ capsuleEnabled: next })
                    }
                  />
                  {Boolean(appSettings.capsuleEnabled) && (
                    <>
                      <SettingToggleRow
                        id="qwitch-capsule-exclude-capture"
                        label={t("settings.capsule.excludeCaptureLabel")}
                        description={t("settings.capsule.excludeCaptureDesc")}
                        checked={Boolean(appSettings.capsuleExcludeFromCapture)}
                        onChange={(next) =>
                          void saveAppSettings({ capsuleExcludeFromCapture: next })
                        }
                      />
                      <div className="settings-row flex-wrap">
                        <div className="min-w-0 flex-1">
                          <div className="card-title">
                            {t("settings.capsule.toggleNowBtn")}
                          </div>
                          <p className="mt-0.5 hint-text">
                            {t("settings.capsule.toggleNowDesc")}
                          </p>
                        </div>
                        <button
                          type="button"
                          disabled={!isTauriRuntime}
                          onClick={() =>
                            void capsuleToggleVisible().catch((err) => {
                              showToast(localizeBackendError(String(err)), "error");
                            })
                          }
                          className="btn btn-sm btn-secondary shrink-0"
                        >
                          {t("settings.capsule.toggleNowBtn")}
                        </button>
                      </div>
                    </>
                  )}
                </div>
              </SettingsCard>

              <SettingsCard
                title={t("settings.auto.jitterTitle")}
                desc={t("settings.auto.jitterDesc")}
                action={
                  <>
                    {jitterDirty && <UnsavedBadge />}
                    <SavedBadge visible={savedKey === "jitter"} />
                    <button
                      type="button"
                      disabled={savingKey === "jitter"}
                      aria-busy={savingKey === "jitter"}
                      onClick={async () => {
                        setSavingKey("jitter");
                        try {
                          const ok = await saveAppSettings({
                            jitterMinMs: jitterRangeMs[0],
                            jitterMaxMs: jitterRangeMs[1],
                          });
                          if (ok) markSaved("jitter");
                        } finally {
                          setSavingKey(null);
                        }
                      }}
                      className={`btn btn-sm shrink-0 gap-1 whitespace-nowrap disabled:cursor-not-allowed disabled:opacity-60 ${
                        jitterDirty ? "btn-primary" : "btn-secondary"
                      }`}
                    >
                      {savingKey === "jitter" ? (
                        <Loader2 className="h-3 w-3 shrink-0 animate-spin" aria-hidden="true" />
                      ) : (
                        <Save className="h-3 w-3 shrink-0" aria-hidden="true" />
                      )}
                      {savingKey === "jitter"
                        ? t("common.saving")
                        : t("settings.auto.saveConfig")}
                    </button>
                  </>
                }
              >
                <div className="settings-rows">
                  <div className="settings-row">
                    <div className="grid w-full grid-cols-1 gap-3 @sm:grid-cols-2">
                      <NumberField
                        id="qwitch-jitter-min"
                        label={t("settings.auto.jitterMin")}
                        unit={t("settings.unit.ms")}
                        value={jitterRangeMs[0]}
                        min={500}
                        max={60000}
                        onChange={(next) => setJitterRangeMs([next, jitterRangeMs[1]])}
                      />
                      <NumberField
                        id="qwitch-jitter-max"
                        label={t("settings.auto.jitterMax")}
                        unit={t("settings.unit.ms")}
                        value={jitterRangeMs[1]}
                        min={500}
                        max={60000}
                        onChange={(next) => setJitterRangeMs([jitterRangeMs[0], next])}
                      />
                    </div>
                    {(jitterRangeMs[0] < 500 || jitterRangeMs[0] > jitterRangeMs[1]) && (
                      <p className="mt-2 text-label-xs text-amber-700 dark:text-amber-300">
                        {t("settings.auto.jitterClampWarn")}
                      </p>
                    )}
                  </div>
                </div>
              </SettingsCard>
            </section>

            <section className="space-y-2">
              <GroupHeading icon={<FileText className="h-3.5 w-3.5" aria-hidden="true" />}>
                {t("settings.group.logging")}
              </GroupHeading>
              <SettingsCard
                title={t("settings.auto.logsTitle")}
                desc={t("settings.auto.logsDesc")}
                action={
                  <>
                    {logsDirty && <UnsavedBadge />}
                    <SavedBadge visible={savedKey === "logs"} />
                    <button
                      type="button"
                      disabled={savingKey === "logs"}
                      aria-busy={savingKey === "logs"}
                      onClick={async () => {
                        setSavingKey("logs");
                        try {
                          const ok = await saveAppSettings({
                            logArchiveAfterDays: Math.min(
                              3650,
                              Math.max(0, Math.floor(logRetention.archiveAfterDays))
                            ),
                            logMaxActiveCount: Math.min(
                              100000,
                              Math.max(0, Math.floor(logRetention.maxActiveCount))
                            ),
                          });
                          if (ok) markSaved("logs");
                        } finally {
                          setSavingKey(null);
                        }
                      }}
                      className={`btn btn-sm shrink-0 gap-1 whitespace-nowrap disabled:cursor-not-allowed disabled:opacity-60 ${
                        logsDirty ? "btn-primary" : "btn-secondary"
                      }`}
                    >
                      {savingKey === "logs" ? (
                        <Loader2 className="h-3 w-3 shrink-0 animate-spin" aria-hidden="true" />
                      ) : (
                        <Save className="h-3 w-3 shrink-0" aria-hidden="true" />
                      )}
                      {savingKey === "logs"
                        ? t("common.saving")
                        : t("settings.auto.saveAndRun")}
                    </button>
                  </>
                }
              >
                <div className="settings-rows">
                  <div className="settings-row">
                    <div className="grid w-full grid-cols-1 gap-3 @sm:grid-cols-2">
                      <NumberField
                        id="qwitch-log-days"
                        label={t("settings.auto.logsDays")}
                        unit={t("settings.unit.days")}
                        value={logRetention.archiveAfterDays}
                        min={0}
                        max={3650}
                        onChange={(next) =>
                          setLogRetention({
                            ...logRetention,
                            archiveAfterDays: next,
                          })
                        }
                      />
                      <NumberField
                        id="qwitch-log-max"
                        label={t("settings.auto.logsMax")}
                        unit={t("settings.unit.count")}
                        value={logRetention.maxActiveCount}
                        min={0}
                        max={100000}
                        onChange={(next) =>
                          setLogRetention({
                            ...logRetention,
                            maxActiveCount: next,
                          })
                        }
                      />
                    </div>
                  </div>
                </div>
              </SettingsCard>
            </section>

            {/* 破坏性 / 高风险操作单独成区：与普通设置拉开层级，
                避免无人值守的敏感开关和日常偏好混在一列。 */}
            <section className="space-y-2">
              <GroupHeading
                tone="danger"
                icon={<ShieldCheck className="h-3.5 w-3.5" aria-hidden="true" />}
              >
                {t("settings.dangerZone")}
              </GroupHeading>
              <SettingsCard desc={t("settings.dangerZoneDesc")} tone="danger">
                <div className="settings-rows">
                  <div className="settings-row settings-row-danger">
                    <label
                      htmlFor="qwitch-auto-claim-daily"
                      className="min-w-0 flex-1 cursor-pointer"
                    >
                      <div className="card-title">
                        {t("settings.auto.claimDailyLabel")}
                      </div>
                      <p className="mt-0.5 hint-text leading-snug">
                        {t("settings.auto.claimDailyDesc")}
                      </p>
                    </label>
                    <ToggleSwitch
                      id="qwitch-auto-claim-daily"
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
                  </div>
                </div>
              </SettingsCard>
            </section>
          </div>
        )}

        {displayTab === "clients" && (
          <div
            role="tabpanel"
            id="settings-panel-clients"
            aria-labelledby="settings-tab-clients"
            data-scene-root
            aria-hidden={activeTab === displayTab ? undefined : true}
            className="space-y-5"
          >
            <section className="space-y-2">
              <GroupHeading icon={<Network className="h-3.5 w-3.5" aria-hidden="true" />}>
                {t("settings.group.gateway")}
              </GroupHeading>
              <SettingsCard
                title={t("gatewayPort.title")}
                desc={t("settings.clients.gatewayDesc")}
              >
                <div className="settings-rows">
                  <div className="settings-row flex-wrap">
                    <label
                      htmlFor="qwitch-gateway-port"
                      className="min-w-0 flex-1 cursor-pointer"
                    >
                      <div className="card-title">
                        {t("settings.clients.portAria")}
                      </div>
                      <p className="mt-0.5 hint-text">
                        <code className="rounded bg-zinc-100 px-1.5 py-0.5 font-mono tabular-nums text-zinc-700 dark:bg-zinc-800 dark:text-zinc-300">
                          {gateway.host}:{gateway.port}
                        </code>
                      </p>
                    </label>
                    <div className="flex shrink-0 flex-wrap items-center gap-2">
                      <input
                        id="qwitch-gateway-port"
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
                        className="field-input w-32 font-mono text-sm"
                      />
                      <button
                        type="button"
                        disabled={portBusy}
                        aria-busy={portChecking}
                        onClick={() => void runPortCheck()}
                        className="btn btn-sm btn-secondary gap-1 disabled:cursor-not-allowed disabled:opacity-60"
                      >
                        {portChecking ? (
                          <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                        ) : null}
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
                        {portApplying ? (
                          <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                        ) : null}
                        {portApplying ? t("gatewayPort.applying") : t("gatewayPort.applyBtn")}
                      </button>
                    </div>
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
              </SettingsCard>
            </section>

            <section className="space-y-2">
              <GroupHeading
                icon={<FolderSearch className="h-3.5 w-3.5" aria-hidden="true" />}
              >
                {t("settings.group.clients")}
              </GroupHeading>
              <SettingsCard
                title={t("settings.clients.title")}
                desc={t("settings.clients.desc")}
                action={
                  <>
                    {pathsDirty && <UnsavedBadge />}
                    <SavedBadge visible={savedKey === "paths"} />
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
                          const ok = await saveAppSettings({
                            customClientPaths: pathDrafts,
                          });
                          if (ok) {
                            setPathDraftsDirty(false);
                            await refreshClientStatuses();
                            markSaved("paths");
                          }
                        } finally {
                          setSavingKey(null);
                        }
                      }}
                      className={`btn btn-sm shrink-0 gap-1 whitespace-nowrap disabled:cursor-not-allowed disabled:opacity-60 ${
                        pathsDirty ? "btn-primary" : "btn-secondary"
                      }`}
                    >
                      {savingKey === "paths" ? (
                        <Loader2 className="h-3 w-3 shrink-0 animate-spin" aria-hidden="true" />
                      ) : (
                        <Save className="h-3 w-3 shrink-0" aria-hidden="true" />
                      )}
                      {savingKey === "paths"
                        ? t("common.saving")
                        : t("settings.clients.savePaths")}
                    </button>
                  </>
                }
              >
                <div className="settings-rows">
                  {orderedAdapters
                    .filter((ad) => ad.capabilities.supportsClientSwitch)
                    .map((ad) => {
                      const status = clientStatuses[ad.id];
                      const running = resolveRunningState(status) === "running";
                      return (
                        <div key={ad.id} className="settings-row">
                          <div className="min-w-0 flex-1 space-y-2">
                            <div className="flex flex-wrap items-center justify-between gap-2">
                              <div className="flex min-w-0 items-center gap-2.5">
                                <ToolBrandIcon toolId={ad.id} size="sm" decorative />
                                <span className="card-title truncate">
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
                                  running ? "badge-success" : "badge-neutral"
                                }`}
                              >
                                {running && (
                                  <span className="dot-success h-1.5 w-1.5 rounded-full" />
                                )}
                                {running
                                  ? t("settings.clients.running")
                                  : resolveRunningState(status) === "unknown"
                                    ? t("settings.clients.runningUnknown")
                                    : t("settings.clients.notRunning")}
                              </span>
                            </div>

                            <div className="grid grid-cols-1 gap-1.5 text-label-xs text-zinc-500 @md:grid-cols-2 dark:text-zinc-400">
                              <div
                                className="truncate"
                                title={
                                  status?.executablePath ??
                                  (status?.detectedUntrustedPath
                                    ? t("settings.clients.untrustedPendingTrust")
                                    : t("settings.clients.notDetected"))
                                }
                              >
                                <span>{t("settings.clients.detectedApp")}</span>
                                <span className="font-mono text-zinc-800 dark:text-zinc-200">
                                  {status?.executablePath ??
                                    (status?.detectedUntrustedPath
                                      ? t("settings.clients.untrustedPendingTrust")
                                      : t("settings.clients.notDetected"))}
                                </span>
                              </div>
                              <div
                                className="truncate"
                                title={status?.configDir ?? t("settings.clients.unknown")}
                              >
                                <span>{t("settings.clients.sessionDir")}</span>
                                <span className="font-mono text-zinc-800 dark:text-zinc-200">
                                  {status?.configDir ?? t("settings.clients.unknown")}
                                </span>
                              </div>
                            </div>

                            {!status?.executablePath && status?.detectedUntrustedPath && (
                              <div className="flex flex-wrap items-center gap-2 rounded-inner border border-amber-500/25 bg-amber-500/5 px-2.5 py-1.5 text-label-xs">
                                <span className="shrink-0 text-zinc-600 dark:text-zinc-300">
                                  {t("settings.clients.untrustedDetectedHint")}
                                </span>
                                <code
                                  className="min-w-0 flex-1 truncate font-mono text-zinc-800 dark:text-zinc-200"
                                  title={status.detectedUntrustedPath}
                                >
                                  {status.detectedUntrustedPath}
                                </code>
                                <button
                                  type="button"
                                  disabled={savingKey === "paths"}
                                  onClick={async () => {
                                    const untrustedPath = status.detectedUntrustedPath;
                                    if (!untrustedPath) return;
                                    const nextDrafts = {
                                      ...pathDrafts,
                                      [ad.id]: untrustedPath,
                                    };
                                    setSavingKey("paths");
                                    try {
                                      const ok = await saveAppSettings({
                                        customClientPaths: nextDrafts,
                                      });
                                      if (ok) {
                                        setPathDrafts(nextDrafts);
                                        setPathDraftsDirty(false);
                                        await refreshClientStatuses();
                                        markSaved("paths");
                                      }
                                    } finally {
                                      setSavingKey(null);
                                    }
                                  }}
                                  className="btn btn-xs btn-primary shrink-0 whitespace-nowrap"
                                >
                                  {t("settings.clients.trustAndUseBtn")}
                                </button>
                              </div>
                            )}

                            {Boolean(pathDrafts[ad.id]?.trim()) || expandedPathIds.has(ad.id) ? (
                              <input
                                type="text"
                                value={pathDrafts[ad.id] ?? ""}
                                aria-label={t("settings.clients.customPathAria", {
                                  name: getToolBrandMeta(ad.id, adapters).name,
                                })}
                                onChange={(e) => {
                                  setPathDrafts((prev) => ({
                                    ...prev,
                                    [ad.id]: e.target.value,
                                  }));
                                  setPathDraftsDirty(true);
                                }}
                                placeholder={t("settings.clients.customPathPlaceholder")}
                                className="field-input w-full font-mono text-label-xs"
                              />
                            ) : (
                              <div>
                                <button
                                  type="button"
                                  onClick={() =>
                                    setExpandedPathIds((prev) => {
                                      const next = new Set(prev);
                                      next.add(ad.id);
                                      return next;
                                    })
                                  }
                                  className="btn btn-xs btn-ghost text-zinc-500 hover:text-zinc-900 dark:text-zinc-400 dark:hover:text-zinc-100"
                                >
                                  {t("settings.clients.overridePathBtn")}
                                </button>
                              </div>
                            )}
                          </div>
                        </div>
                      );
                    })}
                </div>
                {trustedPathEntries.length > 0 && (
                  <div className="mt-3 space-y-1.5 rounded-control border border-amber-500/20 bg-amber-500/5 px-3 py-2.5 dark:border-amber-400/20 dark:bg-amber-400/5">
                    <div className="text-label-xs font-medium text-zinc-700 dark:text-zinc-200">
                      {t("settings.clients.trustedPathsTitle")}
                    </div>
                    <p className="text-label-xs text-zinc-500 dark:text-zinc-400">
                      {t("settings.clients.trustedPathsDesc")}
                    </p>
                    <ul className="space-y-1">
                      {trustedPathEntries.map(([tool, trustedPath]) => (
                        <li
                          key={tool}
                          className="flex items-center justify-between gap-2 text-label-xs"
                        >
                          <div className="min-w-0 flex-1">
                            <span className="text-zinc-700 dark:text-zinc-200">
                              {getToolBrandMeta(tool, adapters).name}
                            </span>
                            <div
                              className="truncate font-mono text-zinc-500 dark:text-zinc-400"
                              title={displayClientPath(trustedPath)}
                            >
                              {displayClientPath(trustedPath)}
                            </div>
                          </div>
                          <button
                            type="button"
                            disabled={savingKey === "paths"}
                            onClick={async () => {
                              const { [tool]: _removed, ...rest } = pathDrafts;
                              const nextDrafts = { ...rest };
                              setSavingKey("paths");
                              try {
                                const ok = await saveAppSettings({
                                  customClientPaths: nextDrafts,
                                });
                                if (ok) {
                                  setPathDrafts(nextDrafts);
                                  setPathDraftsDirty(false);
                                  await refreshClientStatuses();
                                  markSaved("paths");
                                }
                              } finally {
                                setSavingKey(null);
                              }
                            }}
                            aria-label={t("settings.clients.trustedPathRemoveAria", {
                              name: getToolBrandMeta(tool, adapters).name,
                            })}
                            className="btn btn-xs btn-ghost shrink-0 text-zinc-500 hover:text-red-600 dark:text-zinc-400 dark:hover:text-red-400"
                          >
                            {t("settings.clients.trustedPathRemove")}
                          </button>
                        </li>
                      ))}
                    </ul>
                  </div>
                )}
              </SettingsCard>
            </section>
          </div>
        )}

        {displayTab === "plugins" && (
          <div
            role="tabpanel"
            id="settings-panel-plugins"
            aria-labelledby="settings-tab-plugins"
            data-scene-root
            aria-hidden={activeTab === displayTab ? undefined : true}
            className="space-y-3"
          >
            {/* 引导入口：压成一行，不再单独占一张大卡 */}
            {onOpenOnboarding && (
              <div className="surface-card flex flex-wrap items-center gap-x-3 gap-y-2 px-4 py-3">
                <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-control bg-brand-500/10 text-brand-600 dark:text-brand-400">
                  <Compass className="h-3.5 w-3.5" aria-hidden="true" />
                </span>
                <div className="min-w-0 flex-1">
                  <div className="card-title truncate">{t("onboarding.settingsBannerTitle")}</div>
                  <p className="hint-text truncate">{t("onboarding.settingsBannerDesc")}</p>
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

            {/* 内部分栏：同屏只展示一个面板，页面不再无限拉长。
                「已注册适配器」不再是独立区块——它的条目就是插件列表里的
                出口插件（getVisibleTools 的来源即插件目录 + 适配器清单），
                单独再列一遍等于让同一个工具在同一屏出现两次。
                版本号与能力标签已折进插件行本身。 */}
            <SegmentedControl
              ariaLabel={t("settings.plugins.sectionAria")}
              value={pluginSection}
              onChange={(v) => setPluginSection(v as "list" | "trust")}
              options={[
                { value: "list", label: t("settings.plugins.sectionList") },
                ...(isTauriRuntime
                  ? [{ value: "trust", label: t("settings.plugins.sectionTrust") }]
                  : []),
              ]}
            />

            {pluginSection === "list" && (
              <PluginCenterCard
                isTauriRuntime={isTauriRuntime}
                onToast={showToast}
                onPluginsChanged={() => {
                  void reloadExternalPlugins();
                }}
              />
            )}

            {pluginSection === "trust" && isTauriRuntime && (
                <SettingsCard
                  title={t("settings.plugins.trustTitle")}
                  desc={t("settings.plugins.trustDesc")}
                  action={
                    <>
                      <SavedBadge visible={savedKey === "plugins"} />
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
                              markSaved("plugins");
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
                        {savingKey === "plugins"
                          ? t("common.saving")
                          : t("settings.plugins.saveTrust")}
                      </button>
                    </>
                  }
                >
                  {externalPlugins.length === 0 ? (
                    <p className="mt-3 hint-text">{t("settings.plugins.none")}</p>
                  ) : (
                    <div className="settings-rows">
                      {externalPlugins.map((plugin) => {
                        const enabled = trustedDraft.includes(plugin.id);
                        return (
                          <div key={plugin.id} className="settings-row">
                            <div className="min-w-0 flex-1">
                              <div className="card-title truncate">
                                {plugin.name}
                                <span className="ml-2 font-normal text-label-xs text-zinc-500 dark:text-zinc-400">
                                  {plugin.id} · v{plugin.version}
                                </span>
                              </div>
                              {plugin.reserved && (
                                <div className="mt-0.5 text-label-xs text-rose-600 dark:text-rose-400">
                                  {t("settings.plugins.reservedError")}
                                </div>
                              )}
                              {!plugin.reserved && plugin.hashMismatch && (
                                <div className="mt-0.5 text-label-xs text-amber-600 dark:text-amber-400">
                                  {t("settings.plugins.hashMismatchWarn")}
                                </div>
                              )}
                            </div>
                            <ToggleSwitch
                              id={`qwitch-plugin-trust-${plugin.id}`}
                              ariaLabel={t("plugins.toggleAria", {
                                action: enabled
                                  ? t("plugins.actionDisable")
                                  : t("plugins.actionEnable"),
                                name: plugin.name,
                              })}
                              disabled={plugin.reserved}
                              checked={enabled}
                              onChange={(next) =>
                                setTrustedDraft((prev) =>
                                  next
                                    ? [...prev, plugin.id]
                                    : prev.filter((id) => id !== plugin.id)
                                )
                              }
                            />
                          </div>
                        );
                      })}
                    </div>
                  )}
                </SettingsCard>
              )}
          </div>
        )}

        {displayTab === "about" && (
          <div
            role="tabpanel"
            id="settings-panel-about"
            aria-labelledby="settings-tab-about"
            data-scene-root
            aria-hidden={activeTab === displayTab ? undefined : true}
            className="space-y-5"
          >
            <section className="space-y-2">
              <GroupHeading icon={<Info className="h-3.5 w-3.5" aria-hidden="true" />}>
                {t("settings.group.about")}
              </GroupHeading>
              <UpdateCard />
              <section className="surface-card overflow-hidden">
                <div className="qwt-dot-grid flex flex-wrap items-center justify-between gap-3 border-b border-zinc-200/70 px-5 py-4 dark:border-white/[0.06]">
                  <div className="flex min-w-0 items-center gap-3">
                    <span className="qwt-cut-tr inline-flex shrink-0">
                      <QwitchLogo size="md" />
                    </span>
                    <div className="min-w-0">
                      <div className="section-title">{t("settings.about.title")}</div>
                      <p className="mt-0.5 hint-text leading-relaxed">{t("settings.about.desc")}</p>
                    </div>
                  </div>
                  <span className="badge badge-brand font-mono">Local-First Gateway</span>
                </div>
                <div className="px-5 pb-3">
                  <div className="settings-rows mt-0 border-t-0">
                    <div className="settings-row">
                      <div className="min-w-0 flex-1">
                        <div className="card-title">
                          {t("settings.about.protocolLabel")}
                        </div>
                        <p className="mt-0.5 hint-text font-mono">OpenAI / Responses / Anthropic</p>
                      </div>
                    </div>
                    <div className="settings-row">
                      <div className="min-w-0 flex-1">
                        <div className="card-title">
                          {t("settings.about.securityLabel")}
                        </div>
                        <p className="mt-0.5 hint-text">
                          {t("settings.about.securityValue")}
                        </p>
                      </div>
                    </div>
                    <div className="settings-row">
                      <div className="min-w-0 flex-1">
                        <div className="card-title">{t("settings.about.repoLabel")}</div>
                        <p className="mt-0.5 hint-text truncate font-mono">
                          LuckyOneTwoThree/Qwitch
                        </p>
                      </div>
                    </div>
                  </div>
                </div>
              </section>
            </section>
          </div>
        )}
        </div>
      </div>

      {/* 备份弹窗挂在根节点而非某个面板里：切换标签页不应把打开中的弹窗卸载掉。 */}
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
