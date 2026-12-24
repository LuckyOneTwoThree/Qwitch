import { invoke } from "@tauri-apps/api/core";
import {
  DndContext,
  DragOverlay,
  KeyboardSensor,
  PointerSensor,
  closestCenter,
  useSensor,
  useSensors,
  type DragEndEvent,
  type DragStartEvent,
} from "@dnd-kit/core";
import {
  SortableContext,
  arrayMove,
  sortableKeyboardCoordinates,
  useSortable,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import { useCallback, useEffect, useMemo, useState } from "react";
import {
  ArrowLeftRight,
  CircleMinus,
  GripVertical,
  Loader2,
  Plus,
  Puzzle,
  RotateCcw,
  Search,
  Trash2,
} from "lucide-react";
import { setPluginCatalog, usePluginCatalog } from "../../domain/pluginCatalog";
import { useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import { getBuiltinCopy } from "../../domain/toolRegistry";
import type { PluginCapability, PluginItemDto } from "../../types/plugin";
import { AgentBrandIcon, type AgentIconKind } from "../AgentBrandIcon";
import { ToolBrandIcon } from "../ToolBrandIcon";
import { ConfirmDialog } from "../ui/ConfirmDialog";
import { PluginAddDialog } from "./PluginAddDialog";
import { PluginKindBadge } from "./PluginKindBadge";

type PluginModuleFilter = "all" | "egress" | "ingress";
type PluginDirection = "egress" | "ingress";

/**
 * 插件名与标语以 i18n 词典为单一真相源，词典没登记该 id 时回落到 manifest 自带文案。
 * 直接在渲染期调用（不要塞进 useMemo 依赖 —— 见交接文档对 React Compiler 的约束）。
 */
function pluginCopy(plugin: PluginItemDto): { name: string; shortTagline: string } {
  const copy = getBuiltinCopy(plugin.id);
  return {
    name: copy.name ?? plugin.name,
    // 空串交给调用处的 `|| id · v版本` 兜底，避免吞掉外部插件的版本信息。
    shortTagline: copy.short ?? plugin.brand?.shortTagline ?? "",
  };
}

function PluginMark({
  plugin,
  direction,
}: {
  plugin: PluginItemDto;
  direction: PluginDirection;
}) {
  return direction === "egress" ? (
    <ToolBrandIcon toolId={plugin.id} size="sm" decorative />
  ) : (
    <AgentBrandIcon agentId={plugin.id as AgentIconKind} size="sm" decorative />
  );
}

function DragPreviewRow({
  plugin,
  direction,
}: {
  plugin: PluginItemDto;
  direction: PluginDirection;
}) {
  return (
    <div className="flex select-none items-center gap-2.5 rounded-xl border border-zinc-200 bg-white px-2.5 py-2.5 shadow-float ring-1 ring-black/5 dark:border-white/15 dark:bg-zinc-900">
      <PluginMark plugin={plugin} direction={direction} />
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-1.5">
          <span className="truncate text-body font-semibold text-zinc-900 dark:text-zinc-100">
            {pluginCopy(plugin).name}
          </span>
          <PluginKindBadge kind={plugin.kind} />
        </div>
        <p className="mt-0.5 truncate text-label-xs text-zinc-500 dark:text-zinc-400">
          {pluginCopy(plugin).shortTagline || `${plugin.id} · v${plugin.version}`}
        </p>
      </div>
      <GripVertical className="h-4 w-4 shrink-0 text-zinc-400" aria-hidden="true" />
    </div>
  );
}

function SortablePluginRow({
  plugin,
  direction,
  busy,
  dragDisabled,
  onToggle,
  onRemove,
  onPermission,
}: {
  plugin: PluginItemDto;
  direction: PluginDirection;
  busy: boolean;
  dragDisabled: boolean;
  onToggle: (plugin: PluginItemDto) => void;
  onRemove: (plugin: PluginItemDto) => void;
  onPermission: (
    plugin: PluginItemDto,
    capability: PluginCapability,
    granted: boolean
  ) => void;
}) {
  const { t } = useI18n();
  const {
    attributes,
    listeners,
    setNodeRef,
    setActivatorNodeRef,
    transform,
    transition,
    isDragging,
  } = useSortable({ id: plugin.id, disabled: dragDisabled });
  const transportLabel: Record<PluginItemDto["transport"], string> = {
    builtin: t("plugins.transport.builtin"),
    declarative: t("plugins.transport.declarative"),
    subprocess: t("plugins.transport.subprocess"),
  };
  const isExternalEgress = direction === "egress" && plugin.source === "external";

  return (
    <li
      ref={setNodeRef}
      style={{
        transform: CSS.Transform.toString(transform),
        transition,
        zIndex: isDragging ? 1 : undefined,
        willChange: isDragging || transform != null ? "transform" : undefined,
      }}
      className={`group transition-[background-color,opacity,box-shadow] ${
        isDragging
          ? "scale-[0.98] opacity-40 shadow-float"
          : "hover:bg-zinc-50/80 dark:hover:bg-white/[0.03]"
      }`}
    >
      <div className="flex items-center gap-2.5 px-2.5 py-2">
        <button
          ref={setActivatorNodeRef}
          type="button"
          {...attributes}
          {...(dragDisabled ? {} : listeners)}
          disabled={dragDisabled}
          aria-disabled={dragDisabled || undefined}
          aria-label={t("plugins.dragAria")}
          title={
            dragDisabled ? t("plugins.reorderHintFiltered") : t("plugins.dragAria")
          }
          className="inline-flex h-8 w-6 shrink-0 touch-none cursor-grab items-center justify-center rounded text-zinc-400 opacity-70 transition-colors hover:bg-zinc-100 hover:text-zinc-600 hover:opacity-100 active:cursor-grabbing active:bg-zinc-200 focus-visible:opacity-100 disabled:cursor-not-allowed disabled:opacity-30 dark:hover:bg-white/[0.08] dark:hover:text-zinc-200 dark:active:bg-white/[0.12]"
        >
          <GripVertical className="h-4 w-4" aria-hidden="true" />
        </button>

        <PluginMark plugin={plugin} direction={direction} />

        <div className="min-w-0 flex-1 select-text">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="truncate text-body font-semibold text-zinc-900 dark:text-zinc-100">
              {pluginCopy(plugin).name}
            </span>
            {!plugin.enabled && (
              <span className="badge badge-neutral">
                {t("plugins.disabledBadge")}
              </span>
            )}
            {plugin.kind === "hybrid" && (
              // 「混合」= 同时具备出入口能力。它在 PluginKindBadge 里是琥珀色，
              // 这里保持同一语义色与同一枚双向箭头图标，避免同一状态两种长相。
              <span className="badge badge-warn gap-1">
                <ArrowLeftRight className="h-3 w-3 shrink-0" aria-hidden="true" />
                {t("plugins.hybridBadge")}
              </span>
            )}
            {/* 传输方式：内置插件一律是 builtin，写出来只是噪音；
                只有声明式 / 子进程这类非内置插件才值得占一个位置。 */}
            {plugin.transport !== "builtin" && (
              <span className="badge badge-neutral">{transportLabel[plugin.transport]}</span>
            )}
            {plugin.source === "external" && (
              <span className="badge badge-info">{t("plugins.externalBadge")}</span>
            )}
            {/* 版本号与能力：此前这些信息另开一张「已注册适配器」卡片重复列一遍，
                等于让同一个工具在同一屏出现两次。现在折进插件行本身。 */}
            <span className="font-mono text-label-xs text-zinc-400 dark:text-zinc-500">
              v{plugin.version}
            </span>
          </div>
          <div className="mt-0.5 flex min-w-0 items-center gap-1.5">
            <p className="min-w-0 truncate text-label-xs text-zinc-500 dark:text-zinc-400">
              {pluginCopy(plugin).shortTagline || plugin.id}
            </p>
            {plugin.accountCapabilities && (
              <>
                {plugin.accountCapabilities.supportsQuotaQuery && (
                  <span className="chip chip-outline h-5 px-1.5 text-[10px]">
                    {t("onboarding.cap.quota")}
                  </span>
                )}
                {plugin.accountCapabilities.supportsClientSwitch && (
                  <span className="chip chip-outline h-5 px-1.5 text-[10px]">
                    {t("onboarding.cap.switch")}
                  </span>
                )}
                {plugin.accountCapabilities.supportsDailyClaim && (
                  <span className="chip chip-outline h-5 px-1.5 text-[10px]">
                    {t("onboarding.cap.checkin")}
                  </span>
                )}
              </>
            )}
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-1">
          {plugin.source === "external" ? (
            <button
              type="button"
              disabled={busy}
              onClick={() => onRemove(plugin)}
              title={
                plugin.overridesBuiltin
                  ? t("plugins.restoreBuiltinTitle")
                  : t("plugins.uninstallTitle")
              }
              aria-label={
                plugin.overridesBuiltin
                  ? t("plugins.restoreBuiltinTitle")
                  : t("plugins.uninstallTitle")
              }
              className="inline-flex h-7 w-7 items-center justify-center rounded-md text-zinc-400 transition-colors hover:bg-rose-500/10 hover:text-rose-600 active:bg-rose-500/20 disabled:opacity-40 dark:hover:text-rose-400"
            >
              <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          ) : (
            <button
              type="button"
              disabled={busy}
              onClick={() => onRemove(plugin)}
              title={t("plugins.removeBuiltinTitle")}
              aria-label={t("plugins.removeBuiltinTitle")}
              className="inline-flex h-7 w-7 items-center justify-center rounded-md text-zinc-400 transition-colors hover:bg-zinc-100 hover:text-zinc-700 active:bg-zinc-200 disabled:opacity-40 dark:hover:bg-white/[0.08] dark:hover:text-zinc-200 dark:active:bg-white/[0.12]"
            >
              <CircleMinus className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          )}

          {/* 开关：轨道与滑块都在合成层上，位移走 transform 而不是 left，
              避免每帧触发布局（Windows WebView2 上滚动列表时尤其明显）。 */}
          <button
            type="button"
            role="switch"
            aria-checked={plugin.enabled}
            aria-label={t("plugins.toggleAria", {
              action: plugin.enabled
                ? t("plugins.actionDisable")
                : t("plugins.actionEnable"),
              name: pluginCopy(plugin).name,
            })}
            disabled={busy}
            onClick={() => onToggle(plugin)}
            className={`group relative h-5 w-9 shrink-0 rounded-full transition-colors disabled:opacity-50 ${
              plugin.enabled ? "bg-brand-600" : "bg-zinc-300 dark:bg-zinc-600"
            }`}
          >
            <span
              className={`absolute top-0.5 left-0.5 h-4 w-4 origin-center rounded-full bg-white shadow-xs transition-transform duration-200 ease-[var(--ease-spring)] group-active:scale-x-[1.12] ${
                plugin.enabled ? "translate-x-4" : "translate-x-0"
              }`}
            />
          </button>
        </div>
      </div>

      {isExternalEgress && (
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 border-t border-dashed border-zinc-200/70 px-3 py-1.5 pl-10 text-label-xs text-zinc-500 dark:border-white/[0.06] dark:text-zinc-400">
          <span>{t("plugins.permissionsLabel")}</span>
          {(
            [
              ["client_switch", t("plugins.permission.client_switch")],
              ["daily_claim", t("plugins.permission.daily_claim")],
            ] as const
          ).map(([capability, label]) => {
            const granted = plugin.permissions.includes(capability);
            return (
              <label key={capability} className="inline-flex items-center gap-1">
                <input
                  type="checkbox"
                  className="accent-sky-500"
                  checked={granted}
                  disabled={busy}
                  onChange={() => onPermission(plugin, capability, !granted)}
                />
                {label}
              </label>
            );
          })}
        </div>
      )}
    </li>
  );
}

export function PluginCenterCard({
  isTauriRuntime,
  onToast,
  onPluginsChanged,
}: {
  isTauriRuntime: boolean;
  onToast: (msg: string, tone?: "success" | "error" | "warning" | "info") => void;
  onPluginsChanged?: () => void;
}) {
  const { t } = useI18n();
  const [plugins, setPlugins] = useState<PluginItemDto[]>([]);
  const [loading, setLoading] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [installing, setInstalling] = useState(false);
  const [moduleFilter, setModuleFilter] = useState<PluginModuleFilter>("all");
  const [search, setSearch] = useState("");
  const [addOpen, setAddOpen] = useState(false);
  const [pendingRemove, setPendingRemove] = useState<PluginItemDto | null>(null);
  const [pendingPurge, setPendingPurge] = useState<PluginItemDto | null>(null);
  const [purgeAccountsOnUninstall, setPurgeAccountsOnUninstall] = useState(false);
  const [activeDrag, setActiveDrag] = useState<{
    plugin: PluginItemDto;
    direction: PluginDirection;
    width: number;
  } | null>(null);

  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 4 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates })
  );

  /**
   * 预览模式（浏览器里跑，非桌面端运行时）没有后端可问，
   * 而 main.tsx 在预览模式下会把前端夹具目录装载进插件目录。
   * 这里把它折成列表所需的最小形状，
   * 否则插件中心在预览模式下是一个空壳（列表、计数、全是空的），
   * 布局问题根本看不出来。
   *
   * 注意：这份兜底只在**渲染期**参与，不进 loadPlugins 的依赖链。
   * 插件目录每次 publish 都会产生新的数组引用，若让它进依赖链，
   * 就会形成「加载 → publish → 新引用 → 加载」的无限渲染循环。
   */
  const catalog = usePluginCatalog();
  const previewPlugins = useMemo<PluginItemDto[]>(
    () =>
      catalog.map((entry) => ({
        id: entry.id,
        name: entry.name,
        version: "1.0.0",
        order: entry.order,
        kind: entry.kind,
        transport: "builtin",
        source: entry.source,
        enabled: entry.enabled ?? true,
        added: entry.added ?? true,
        egressOrder: entry.egressOrder,
        ingressOrder: entry.ingressOrder,
        overridesBuiltin: false,
        shortTagline: entry.brand?.shortTagline ?? "",
        brand: entry.brand ?? { shortTagline: "" },
        reasoningEfforts: [],
        wireProtocols: [],
        permissions: [],
      })),
    [catalog]
  );

  /** 渲染用列表：桌面端用后端目录，预览模式用前端夹具兜底。 */
  const activePlugins = isTauriRuntime ? plugins : previewPlugins;

  const loadPlugins = useCallback(async () => {
    if (!isTauriRuntime) return;
    setLoading(true);
    try {
      const list = await invoke<PluginItemDto[]>("list_plugins_cmd");
      setPlugins(list);
      setPluginCatalog(list);
    } catch (e) {
      onToast(localizeBackendError(String(e)), "error");
    } finally {
      setLoading(false);
    }
  }, [isTauriRuntime, onToast]);

  useEffect(() => {
    void loadPlugins();
  }, [loadPlugins]);

  const applyList = (next: PluginItemDto[]) => {
    setPlugins(next);
    setPluginCatalog(next);
    onPluginsChanged?.();
  };

  const handleInstallPath = async (sourcePath: string | null) => {
    if (!sourcePath) return;
    setInstalling(true);
    try {
      const installed = await invoke<PluginItemDto>("install_external_plugin_cmd", {
        sourcePath,
      });
      await loadPlugins();
      onPluginsChanged?.();
      const warnings = (installed.warnings ?? []).map((w) => localizeBackendError(w));
      if (warnings.length > 0) {
        onToast(
          t("plugins.installedWithWarningsToast", {
            name: installed.name,
            id: installed.id,
            warnings: warnings.join("; "),
          }),
          "warning"
        );
      } else {
        onToast(t("plugins.installedToast", { name: installed.name, id: installed.id }), "success");
      }
    } catch (e) {
      const msg = localizeBackendError(String(e));
      const cancelled =
        msg.includes(t("plugins.cancelledText")) ||
        /cancel+ed/i.test(msg) ||
        msg.includes("trust was not granted");
      if (!cancelled) onToast(msg, "error");
    } finally {
      setInstalling(false);
    }
  };

  const pickAndInstall = async (kind: "file" | "folder") => {
    try {
      const picked = await invoke<string | null>(
        kind === "file" ? "pick_file" : "pick_folder",
        kind === "file" ? { extensions: ["zip", "json"] } : {}
      );
      await handleInstallPath(picked);
    } catch (e) {
      onToast(localizeBackendError(String(e)), "error");
    }
  };

  const handleToggle = async (plugin: PluginItemDto) => {
    setBusyId(plugin.id);
    try {
      const next = await invoke<PluginItemDto[]>("toggle_plugin_cmd", {
        pluginId: plugin.id,
        enabled: !plugin.enabled,
      });
      applyList(next);
      onToast(
        t("plugins.toggledToast", {
          name: pluginCopy(plugin).name,
          state: !plugin.enabled ? t("common.enabled") : t("common.disabled"),
        }),
        "success"
      );
    } catch (e) {
      onToast(localizeBackendError(String(e)), "error");
    } finally {
      setBusyId(null);
    }
  };

  const installed = useMemo(
    () => activePlugins.filter((plugin) => plugin.added !== false),
    [activePlugins]
  );

  const directionOf = (plugin: PluginItemDto, direction: PluginDirection) =>
    direction === "egress"
      ? plugin.kind === "egress" || plugin.kind === "hybrid"
      : plugin.kind === "ingress" || plugin.kind === "hybrid";

  const orderOf = (plugin: PluginItemDto, direction: PluginDirection) =>
    direction === "egress"
      ? (plugin.egressOrder ?? plugin.order)
      : (plugin.ingressOrder ?? plugin.order);

  const sortDirection = (list: PluginItemDto[], direction: PluginDirection) =>
    [...list].sort(
      (a, b) => orderOf(a, direction) - orderOf(b, direction) || a.id.localeCompare(b.id)
    );

  const applyOrderLocally = (direction: PluginDirection, ids: string[]) => {
    setPlugins((prev) =>
      prev.map((plugin) => {
        const index = ids.indexOf(plugin.id);
        if (index < 0) return plugin;
        return direction === "egress"
          ? { ...plugin, egressOrder: index, order: index }
          : {
              ...plugin,
              ingressOrder: index,
              order: plugin.kind === "ingress" ? index : plugin.order,
            };
      })
    );
  };

  const persistOrder = async (direction: PluginDirection, orderedIds: string[]) => {
    setBusyId(`order:${direction}`);
    try {
      const next = await invoke<PluginItemDto[]>("set_plugin_order_cmd", {
        direction,
        orderedIds,
      });
      applyList(next);
    } catch (e) {
      onToast(localizeBackendError(String(e)), "error");
      await loadPlugins();
    } finally {
      setBusyId(null);
    }
  };

  const handleResetOrder = async (direction: PluginDirection) => {
    setBusyId(`order:${direction}`);
    try {
      const next = await invoke<PluginItemDto[]>("reset_plugin_order_cmd", {
        direction,
      });
      applyList(next);
      onToast(t("plugins.resetOrderToast"), "success");
    } catch (e) {
      onToast(localizeBackendError(String(e)), "error");
    } finally {
      setBusyId(null);
    }
  };

  const handleDragStart = (direction: PluginDirection) => (event: DragStartEvent) => {
    const plugin = installed.find((item) => item.id === String(event.active.id));
    if (!plugin) return;
    setActiveDrag({
      plugin,
      direction,
      width: event.active.rect.current.initial?.width ?? 420,
    });
  };

  const handleDragEnd =
    (direction: PluginDirection) => (event: DragEndEvent) => {
      setActiveDrag(null);
      // 搜索会过滤展示列表，此时拖动排序语义含糊（全量索引 vs 可见索引），
      // 直接禁用；清空搜索后再排序。任何启停/卸载进行中也不允许并发拖拽。
      if (search.trim() || busyId !== null) return;
      const { active, over } = event;
      if (!over || active.id === over.id) return;
      const fullIds = sortDirection(
        installed.filter((plugin) => directionOf(plugin, direction)),
        direction
      ).map((plugin) => plugin.id);
      const from = fullIds.indexOf(String(active.id));
      const to = fullIds.indexOf(String(over.id));
      if (from < 0 || to < 0 || from === to) return;
      const nextIds = arrayMove(fullIds, from, to);
      applyOrderLocally(direction, nextIds);
      void persistOrder(direction, nextIds);
    };

  const handleAddMany = async (ids: string[]): Promise<boolean> => {
    if (ids.length === 0) return true;
    setBusyId("add");
    try {
      let last: PluginItemDto[] | null = null;
      for (const id of ids) {
        last = await invoke<PluginItemDto[]>("add_plugin_cmd", { pluginId: id });
      }
      if (last) applyList(last);
      onToast(t("plugins.addedManyToast", { count: ids.length }), "success");
      return true;
    } catch (e) {
      onToast(localizeBackendError(String(e)), "error");
      await loadPlugins();
      // 部分 ID 可能已添加成功，必须通知父级刷新账号模拟器等派生数据。
      onPluginsChanged?.();
      return false;
    } finally {
      setBusyId(null);
    }
  };

  const handleRemoveBuiltin = async (plugin: PluginItemDto) => {
    setBusyId(plugin.id);
    try {
      const next = await invoke<PluginItemDto[]>("remove_plugin_cmd", {
        pluginId: plugin.id,
      });
      applyList(next);
      onToast(t("plugins.removedBuiltinToast", { name: pluginCopy(plugin).name }), "success");
    } catch (e) {
      onToast(localizeBackendError(String(e)), "error");
    } finally {
      setBusyId(null);
    }
  };

  const handleRequestPurge = (plugin: PluginItemDto) => {
    setAddOpen(false);
    setPendingPurge(plugin);
  };

  const handlePurgeRemovedData = async (plugin: PluginItemDto) => {
    setBusyId(`purge:${plugin.id}`);
    try {
      const count = await invoke<number>("purge_removed_plugin_data_cmd", {
        pluginId: plugin.id,
      });
      onToast(t("plugins.purgeDataToast", { count }), "success");
      await loadPlugins();
      onPluginsChanged?.();
    } catch (e) {
      onToast(localizeBackendError(String(e)), "error");
    } finally {
      setBusyId(null);
    }
  };

  const handleRemoveExternal = async (plugin: PluginItemDto, purgeAccounts = false) => {
    setBusyId(plugin.id);
    try {
      const next = await invoke<PluginItemDto[]>("remove_external_plugin_cmd", {
        pluginId: plugin.id,
        purgeAccounts,
      });
      applyList(next);
      onToast(
        plugin.overridesBuiltin
          ? t("plugins.removedOverrideToast", { name: pluginCopy(plugin).name })
          : t("plugins.removedToast", { name: pluginCopy(plugin).name }),
        "success"
      );
    } catch (e) {
      onToast(localizeBackendError(String(e)), "error");
    } finally {
      setBusyId(null);
    }
  };

  const handlePermission = async (
    plugin: PluginItemDto,
    capability: PluginCapability,
    granted: boolean
  ) => {
    setBusyId(plugin.id);
    try {
      const nextPermissions = granted
        ? Array.from(new Set([...plugin.permissions, capability]))
        : plugin.permissions.filter((item) => item !== capability);
      const next = await invoke<PluginItemDto[]>("set_plugin_permissions_cmd", {
        pluginId: plugin.id,
        permissions: nextPermissions,
      });
      applyList(next);
    } catch (e) {
      onToast(localizeBackendError(String(e)), "error");
    } finally {
      setBusyId(null);
    }
  };

  const searchMatch = (plugin: PluginItemDto) => {
    const q = search.trim().toLowerCase();
    if (!q) return true;
    return [pluginCopy(plugin).name, plugin.id, pluginCopy(plugin).shortTagline]
      .join(" ")
      .toLowerCase()
      .includes(q);
  };

  const egressList = useMemo(
    () =>
      sortDirection(
        installed.filter(
          (plugin) => directionOf(plugin, "egress") && searchMatch(plugin)
        ),
        "egress"
      ),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [installed, search]
  );
  const ingressList = useMemo(
    () =>
      sortDirection(
        installed.filter(
          (plugin) => directionOf(plugin, "ingress") && searchMatch(plugin)
        ),
        "ingress"
      ),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [installed, search]
  );

  const renderSection = (
    direction: PluginDirection,
    title: string,
    subtitle: string,
    items: PluginItemDto[]
  ) => {
    const enabledCount = items.filter((plugin) => plugin.enabled).length;
    return (
      <section className="mt-4">
        <div className="flex flex-wrap items-center justify-between gap-2 px-1">
          <div className="flex items-center gap-2">
            <span className="section-title">{title}</span>
            <span className="text-label-xs tabular-nums text-zinc-500 dark:text-zinc-400">
              {t("plugins.enabledCount", { enabled: enabledCount, total: items.length })}
            </span>
          </div>
          {items.length > 0 && (
            <button
              type="button"
              disabled={busyId === `order:${direction}`}
              onClick={() => void handleResetOrder(direction)}
              className="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-label-xs text-zinc-500 transition-colors hover:bg-zinc-100 hover:text-zinc-700 active:bg-zinc-200 disabled:opacity-50 dark:text-zinc-400 dark:hover:bg-white/[0.06] dark:hover:text-zinc-200 dark:active:bg-white/[0.1]"
            >
              <RotateCcw className="h-3.5 w-3.5" aria-hidden="true" />
              {t("plugins.resetOrder")}
            </button>
          )}
        </div>
        <p className="mt-0.5 px-1 text-label-xs text-zinc-500 dark:text-zinc-400">
          {subtitle}
        </p>

        {items.length === 0 ? (
          <div className="mt-2 rounded-lg border border-dashed border-zinc-200 px-3 py-4 text-center text-label-xs text-zinc-500 dark:border-white/10 dark:text-zinc-400">
            {t("plugins.emptySection")}
          </div>
        ) : (
          <DndContext
            sensors={sensors}
            collisionDetection={closestCenter}
            onDragStart={handleDragStart(direction)}
            onDragEnd={handleDragEnd(direction)}
            onDragCancel={() => setActiveDrag(null)}
          >
            <SortableContext
              items={items.map((plugin) => plugin.id)}
              strategy={verticalListSortingStrategy}
            >
              <ul className="mt-2 overflow-hidden rounded-xl border border-zinc-200/80 bg-white/80 dark:border-white/[0.08] dark:bg-zinc-900/50">
                {items.map((plugin) => (
                  <SortablePluginRow
                    key={plugin.id}
                    plugin={plugin}
                    direction={direction}
                    // 预览模式没有后端可写：启停、排序、权限一律置为只读，
                    // 否则点了只会弹一个「命令不存在」的错误提示。
                    busy={busyId === plugin.id || !isTauriRuntime}
                    dragDisabled={!isTauriRuntime || search.trim().length > 0 || busyId !== null}
                    onToggle={(item) => void handleToggle(item)}
                    onRemove={(item) => {
                      setPurgeAccountsOnUninstall(false);
                      setPendingRemove(item);
                    }}
                    onPermission={(item, capability, granted) =>
                      void handlePermission(item, capability, granted)
                    }
                  />
                ))}
              </ul>
            </SortableContext>
            <DragOverlay
              dropAnimation={{
                duration: 180,
                easing: "cubic-bezier(0.22, 1, 0.36, 1)",
              }}
            >
              {activeDrag?.direction === direction ? (
                <div style={{ width: activeDrag.width }}>
                  <DragPreviewRow
                    plugin={activeDrag.plugin}
                    direction={activeDrag.direction}
                  />
                </div>
              ) : null}
            </DragOverlay>
          </DndContext>
        )}
      </section>
    );
  };

  const tabCounts = {
    all: installed.length,
    egress: installed.filter((plugin) => directionOf(plugin, "egress")).length,
    ingress: installed.filter((plugin) => directionOf(plugin, "ingress")).length,
  };

  return (
    <div className="surface-card p-5 @lg:col-span-2">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <div className="section-title flex items-center gap-2">
            <Puzzle className="h-4 w-4 text-brand-500" aria-hidden="true" />
            {t("plugins.centerTitle")}
          </div>
          <p className="mt-1 text-meta text-zinc-600 dark:text-zinc-400">
            {t("plugins.centerDesc")}
          </p>
        </div>
        {isTauriRuntime && (
          <button
            type="button"
            onClick={() => setAddOpen(true)}
            className="btn btn-sm btn-primary gap-1.5 whitespace-nowrap"
          >
            <Plus className="h-3.5 w-3.5" aria-hidden="true" />
            {t("plugins.addPlugin")}
          </button>
        )}
      </div>

      {/* 预览模式（浏览器预览，非桌面端运行时）也照常渲染列表：
          列表数据来自前端夹具目录，行内交互（启停 / 排序 / 权限）置为只读。
          此前预览模式在这里直接短路成一句提示，整块插件中心变成空壳——
          布局是否臃肿、行密度是否合理，在预览里根本看不出来。 */}
      {loading && plugins.length === 0 ? (
        <div className="mt-3 flex items-center gap-2 text-meta text-zinc-500">
          <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
          {t("plugins.loading")}
        </div>
      ) : (
        <>
          {!isTauriRuntime && (
            <p className="mt-3 text-meta text-zinc-500 dark:text-zinc-400">
              {t("plugins.previewNotice")}
            </p>
          )}
          <div className="mt-3 flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-1.5">
              {(
                [
                  {
                    id: "all",
                    label: t("plugins.filterAll", { count: tabCounts.all }),
                  },
                  {
                    id: "egress",
                    label: t("plugins.filterEgress", { count: tabCounts.egress }),
                  },
                  {
                    id: "ingress",
                    label: t("plugins.filterIngress", { count: tabCounts.ingress }),
                  },
                ] as const
              ).map((tab) => {
                const active = moduleFilter === tab.id;
                return (
                  <button
                    key={tab.id}
                    type="button"
                    aria-pressed={active}
                    onClick={() => setModuleFilter(tab.id)}
                    // 过滤芯片走全站统一的 .chip 家族：
                    // 未选中用 chip-outline（带 1px 边界，避免在白底上「漂浮」，
                    // 选中用 chip-active（品牌实心），与托盘筛选条完全一致。
                    className={`chip chip-outline ${
                      active ? "chip-active" : ""
                    }`}
                  >
                    {tab.label}
                  </button>
                );
              })}
            </div>
            {(installed.length > 8 || Boolean(search)) && (
              <div className="relative w-full max-w-[220px]">
                <Search
                  className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-zinc-400"
                  aria-hidden="true"
                />
                <input
                  value={search}
                  onChange={(e) => setSearch(e.target.value)}
                  placeholder={t("plugins.searchPlaceholder")}
                  aria-label={t("plugins.searchAria")}
                  className="field-input w-full py-1.5 pr-8 pl-8 text-meta"
                />
              </div>
            )}
          </div>

          {installed.length === 0 ? (
            <div className="mt-4 rounded-xl border border-dashed border-zinc-200 px-4 py-8 text-center dark:border-white/10">
              <Puzzle
                className="mx-auto h-6 w-6 text-zinc-300 dark:text-zinc-600"
                aria-hidden="true"
              />
              <p className="mt-2 text-body font-medium text-zinc-700 dark:text-zinc-300">
                {t("plugins.emptyInstalled")}
              </p>
              <p className="mt-1 text-label-xs text-zinc-500 dark:text-zinc-400">
                {t("plugins.emptyInstalledDesc")}
              </p>
              {isTauriRuntime && (
                <button
                  type="button"
                  onClick={() => setAddOpen(true)}
                  className="btn btn-sm btn-primary mt-3 gap-1.5"
                >
                  <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                  {t("plugins.addPlugin")}
                </button>
              )}
            </div>
          ) : (
            <>
              {(moduleFilter === "all" || moduleFilter === "egress") &&
                renderSection(
                  "egress",
                  t("plugins.egressTitle"),
                  t("plugins.egressSubtitle"),
                  egressList
                )}
              {(moduleFilter === "all" || moduleFilter === "ingress") &&
                renderSection(
                  "ingress",
                  t("plugins.ingressTitle"),
                  t("plugins.ingressSubtitle"),
                  ingressList
                )}
            </>
          )}
        </>
      )}

      <PluginAddDialog
        open={addOpen}
        plugins={plugins}
        busy={busyId === "add"}
        installing={installing}
        onClose={() => setAddOpen(false)}
        onAdd={handleAddMany}
        onImportFile={() => void pickAndInstall("file")}
        onImportFolder={() => void pickAndInstall("folder")}
        onRequestPurge={handleRequestPurge}
      />

      <ConfirmDialog
        open={Boolean(pendingRemove)}
        title={
          pendingRemove?.source === "external"
            ? t("plugins.confirmUninstallTitle")
            : t("plugins.confirmRemoveTitle")
        }
        description={
          pendingRemove?.source === "external"
            ? t("plugins.confirmUninstallDesc", { name: pendingRemove?.name ?? "" })
            : t("plugins.confirmRemoveDesc", { name: pendingRemove?.name ?? "" })
        }
        confirmLabel={
          pendingRemove?.source === "external"
            ? t("plugins.uninstall")
            : t("plugins.removeBuiltin")
        }
        danger={pendingRemove?.source === "external"}
        extra={
          pendingRemove?.source === "external" && !pendingRemove.overridesBuiltin ? (
            <label className="flex cursor-pointer items-start gap-2 rounded-lg bg-zinc-900/[0.03] p-2.5 text-xs text-zinc-600 dark:bg-white/[0.04] dark:text-zinc-300">
              <input
                type="checkbox"
                checked={purgeAccountsOnUninstall}
                onChange={(e) => setPurgeAccountsOnUninstall(e.target.checked)}
                className="mt-0.5"
              />
              <span>
                <span className="font-medium">{t("plugins.purgeAccountsLabel")}</span>
                <span className="mt-0.5 block text-[11px] text-zinc-500 dark:text-zinc-400">
                  {t("plugins.purgeAccountsHint")}
                </span>
              </span>
            </label>
          ) : null
        }
        onCancel={() => setPendingRemove(null)}
        onConfirm={async () => {
          const plugin = pendingRemove;
          setPendingRemove(null);
          if (!plugin) return;
          if (plugin.source === "external") {
            await handleRemoveExternal(plugin, purgeAccountsOnUninstall);
          } else {
            await handleRemoveBuiltin(plugin);
          }
        }}
      />

      <ConfirmDialog
        open={Boolean(pendingPurge)}
        title={t("plugins.confirmPurgeTitle")}
        description={t("plugins.confirmPurgeDesc", {
          name: pendingPurge?.name ?? "",
        })}
        confirmLabel={t("plugins.purgeConfirmLabel")}
        danger
        onCancel={() => setPendingPurge(null)}
        onConfirm={async () => {
          const plugin = pendingPurge;
          setPendingPurge(null);
          if (plugin) await handlePurgeRemovedData(plugin);
        }}
      />
    </div>
  );
}
