import { useEffect, useMemo, useState } from "react";
import {
  ArrowDownLeft,
  ArrowLeftRight,
  ArrowUpRight,
  Check,
  FolderPlus,
  Loader2,
  PackagePlus,
  Search,
  Trash2,
  X,
} from "lucide-react";
import { useI18n } from "../../i18n";
import { getBuiltinCopy } from "../../domain/toolRegistry";

/** 插件名与标语以 i18n 词典为单一真相源，词典没登记该 id 时回落到 manifest 自带文案。 */
function pluginCopy(plugin: { id: string; name: string; brand?: { shortTagline?: string } }) {
  const copy = getBuiltinCopy(plugin.id);
  return {
    name: copy.name ?? plugin.name,
    shortTagline: copy.short ?? plugin.brand?.shortTagline ?? "",
  };
}
import type { PluginItemDto } from "../../types/plugin";
import { AgentBrandIcon, type AgentIconKind } from "../AgentBrandIcon";
import { ToolBrandIcon } from "../ToolBrandIcon";
import { Modal } from "../ui/Modal";
import { PluginKindBadge } from "./PluginKindBadge";

type KindFilter = "all" | "egress" | "ingress";

export function PluginAddDialog({
  open,
  plugins,
  busy,
  installing,
  onClose,
  onAdd,
  onImportFile,
  onImportFolder,
  onRequestPurge,
}: {
  open: boolean;
  plugins: PluginItemDto[];
  busy: boolean;
  installing: boolean;
  onClose: () => void;
  onAdd: (ids: string[]) => void | Promise<void>;
  onImportFile: () => void;
  onImportFolder: () => void;
  /** 请求清理某「已移除」插件的残留数据（父组件负责二次确认）。 */
  onRequestPurge: (plugin: PluginItemDto) => void;
}) {
  const { t } = useI18n();
  const [query, setQuery] = useState("");
  const [kindFilter, setKindFilter] = useState<KindFilter>("all");
  const [selected, setSelected] = useState<Set<string>>(new Set());

  // 父组件在「清理残留数据」等场景会直接关闭弹窗而不走 close()，
  // 这里兜底清空搜索、筛选与勾选，避免下次打开看到上一次的陈旧状态。
  useEffect(() => {
    if (!open) {
      setQuery("");
      setKindFilter("all");
      setSelected(new Set());
    }
  }, [open]);

  const baseAvailable = useMemo(
    () => plugins.filter((plugin) => plugin.added === false),
    [plugins]
  );

  const searchedAvailable = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return baseAvailable;
    return baseAvailable.filter((plugin) =>
      [pluginCopy(plugin).name, plugin.id, pluginCopy(plugin).shortTagline]
        .join(" ")
        .toLowerCase()
        .includes(q)
    );
  }, [baseAvailable, query]);

  const filterCounts = useMemo(
    () => ({
      all: searchedAvailable.length,
      egress: searchedAvailable.filter(
        (p) => p.kind === "egress" || p.kind === "hybrid"
      ).length,
      ingress: searchedAvailable.filter(
        (p) => p.kind === "ingress" || p.kind === "hybrid"
      ).length,
    }),
    [searchedAvailable]
  );

  const visiblePlugins = useMemo(() => {
    if (kindFilter === "all") return searchedAvailable;
    return searchedAvailable.filter(
      (p) => p.kind === kindFilter || p.kind === "hybrid"
    );
  }, [searchedAvailable, kindFilter]);

  const groupedSections = useMemo(() => {
    const egress = searchedAvailable.filter((p) => p.kind === "egress");
    const ingress = searchedAvailable.filter((p) => p.kind === "ingress");
    const hybrid = searchedAvailable.filter((p) => p.kind === "hybrid");
    return [
      {
        key: "egress" as const,
        title: t("plugins.groupEgressTitle"),
        desc: t("plugins.groupEgressDesc"),
        dotClass: "bg-emerald-500",
        items: egress,
      },
      {
        key: "ingress" as const,
        title: t("plugins.groupIngressTitle"),
        desc: t("plugins.groupIngressDesc"),
        dotClass: "bg-sky-500",
        items: ingress,
      },
      {
        key: "hybrid" as const,
        title: t("plugins.groupHybridTitle"),
        desc: t("plugins.groupHybridDesc"),
        dotClass: "bg-amber-500",
        items: hybrid,
      },
    ].filter((section) => section.items.length > 0);
  }, [searchedAvailable, t]);

  const close = () => {
    setQuery("");
    setKindFilter("all");
    setSelected(new Set());
    onClose();
  };

  const toggle = (id: string) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const confirm = async () => {
    if (selected.size === 0 || busy) return;
    await onAdd(Array.from(selected));
    close();
  };

  const renderPluginRow = (plugin: PluginItemDto) => {
    const checked = selected.has(plugin.id);
    return (
      <li
        key={plugin.id}
        className={`flex items-center gap-1 pr-2 transition-colors ${
          checked ? "bg-brand-500/[0.05] dark:bg-brand-400/[0.08]" : ""
        }`}
      >
        <label className="flex flex-1 cursor-pointer items-center gap-3 px-5 py-3 transition hover:bg-zinc-50 dark:hover:bg-white/[0.03]">
          <input
            type="checkbox"
            checked={checked}
            onChange={() => toggle(plugin.id)}
            className="h-4 w-4 accent-brand-600 dark:accent-brand-400"
          />
          {plugin.kind === "ingress" ? (
            <AgentBrandIcon
              agentId={plugin.id as AgentIconKind}
              size="sm"
              decorative
            />
          ) : (
            <ToolBrandIcon toolId={plugin.id} size="sm" decorative />
          )}
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-1.5">
              <span className="truncate text-body font-semibold text-zinc-900 dark:text-zinc-100">
                {pluginCopy(plugin).name}
              </span>
              <PluginKindBadge kind={plugin.kind} />
            </div>
            <p className="mt-0.5 truncate text-label-xs text-zinc-500 dark:text-zinc-400">
              {pluginCopy(plugin).shortTagline || plugin.id} · v{plugin.version}
            </p>
          </div>
        </label>
        <button
          type="button"
          onClick={() => onRequestPurge(plugin)}
          title={t("plugins.purgeData")}
          aria-label={t("plugins.purgeData")}
          className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-zinc-400 transition-colors hover:bg-rose-500/10 hover:text-rose-600 active:bg-rose-500/20 dark:hover:text-rose-400"
        >
          <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
        </button>
      </li>
    );
  };

  return (
    <Modal
      open={open}
      onClose={close}
      labelledBy="plugin-add-title"
      maxWidthClass="max-w-2xl"
      flush
    >
      {/* 标题栏：左侧用一枚「45° 错位切口」的品牌方块把图标与标题连成一体。
          这是品牌形态语言里语义成立的位置：模态框标题栏是把当前上下文
          「接到某个动作上」的地方，所以允许出现一处错位互锁的切口。
          全站只此一处系统性品牌赌注，其余位置只用品牌色，不叠形态。 */}
      <div className="flex items-start justify-between gap-3 border-b border-zinc-200/80 px-5 py-4 dark:border-white/[0.08]">
        <div className="flex min-w-0 items-start gap-3">
          <span
            aria-hidden="true"
            className="qwt-cut-tr mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center bg-brand-600 text-white dark:bg-brand-400 dark:text-zinc-950"
            style={{ "--qwt-cut": "8px" } as React.CSSProperties}
          >
            <PackagePlus className="h-4 w-4" />
          </span>
          <div className="min-w-0">
            <h3
              id="plugin-add-title"
              className="section-title tracking-[-0.02em]"
            >
              {t("plugins.addDialogTitle")}
            </h3>
            <p className="mt-1 text-meta text-zinc-600 dark:text-zinc-400">
              {t("plugins.addDialogDesc")}
            </p>
          </div>
        </div>
        <button
          type="button"
          onClick={close}
          className="btn btn-icon btn-ghost shrink-0"
          aria-label={t("confirm.closeAria")}
          title={t("confirm.closeAria")}
        >
          <X className="h-4 w-4" aria-hidden="true" />
        </button>
      </div>

      <div className="space-y-2.5 border-b border-zinc-200/80 px-5 py-3 dark:border-white/[0.08]">
        <div className="relative">
          <Search
            className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-zinc-400"
            aria-hidden="true"
          />
          <input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t("plugins.searchPlaceholder")}
            aria-label={t("plugins.searchAria")}
            className="field-input w-full py-1.5 pr-8 pl-8 text-xs"
          />
        </div>

        <div
          role="group"
          aria-label={t("plugins.addFilterAll")}
          className="flex flex-wrap items-center gap-1.5"
        >
          {/* 分类筛选统一走 .chip 家族：未选中 = chip-outline（中性描边），
              选中 = chip-active（品牌实心）。
              此前这里给「出口 / 入口」分别用了翡翠绿与天蓝——那是语义色，
              而出口/入口只是类别，不是「好/坏/警告」；方向信息已经由
              ArrowUpRight / ArrowDownLeft 图标承担，颜色不该重复表达。 */}
          <button
            type="button"
            aria-pressed={kindFilter === "all"}
            onClick={() => setKindFilter("all")}
            className={`chip chip-outline ${kindFilter === "all" ? "chip-active" : ""}`}
          >
            <span>{t("plugins.addFilterAll")}</span>
            <span className="font-mono text-label-xs tabular-nums opacity-75">
              {filterCounts.all}
            </span>
          </button>

          <button
            type="button"
            aria-pressed={kindFilter === "egress"}
            onClick={() => setKindFilter("egress")}
            className={`chip chip-outline ${kindFilter === "egress" ? "chip-active" : ""}`}
          >
            <ArrowUpRight className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            <span>{t("plugins.addFilterEgress")}</span>
            <span className="font-mono text-label-xs tabular-nums opacity-80">
              {filterCounts.egress}
            </span>
          </button>

          <button
            type="button"
            aria-pressed={kindFilter === "ingress"}
            onClick={() => setKindFilter("ingress")}
            className={`chip chip-outline ${kindFilter === "ingress" ? "chip-active" : ""}`}
          >
            <ArrowDownLeft className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            <span>{t("plugins.addFilterIngress")}</span>
            <span className="font-mono text-label-xs tabular-nums opacity-80">
              {filterCounts.ingress}
            </span>
          </button>
        </div>
      </div>

      <div className="max-h-[360px] overflow-y-auto">
        {baseAvailable.length === 0 ? (
          <p className="px-5 py-10 text-center text-meta text-zinc-500 dark:text-zinc-400">
            {t("plugins.noAvailable")}
          </p>
        ) : visiblePlugins.length === 0 ? (
          <p className="px-5 py-10 text-center text-meta text-zinc-500 dark:text-zinc-400">
            {t("plugins.noMatchFilter")}
          </p>
        ) : kindFilter === "all" ? (
          <div>
            {groupedSections.map((section) => (
              <div key={section.key}>
                {/* 分组标题栏：粘在列表顶部，不透明底色（不透明是为了粘住时
                    内容不会从标题栏下面透出来）。「混合」组额外挂一个
                    品牌互锁节点——它是三类里唯一真正「双向」的。 */}
                <div className="sticky top-0 z-10 flex items-center justify-between gap-2 border-y border-zinc-200/70 bg-zinc-50 px-5 py-1.5 first:border-t-0 dark:border-white/[0.06] dark:bg-zinc-900">
                  <div className="flex items-center gap-1.5">
                    <span
                      aria-hidden="true"
                      className={`h-1.5 w-1.5 rounded-full ${section.dotClass}`}
                    />
                    {section.key === "hybrid" && (
                      <ArrowLeftRight
                        className="h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400"
                        aria-hidden="true"
                      />
                    )}
                    <span className="text-label-xs font-semibold text-zinc-700 dark:text-zinc-200">
                      {section.title}
                    </span>
                    <span className="font-mono text-label-xs tabular-nums text-zinc-400 dark:text-zinc-500">
                      {section.items.length}
                    </span>
                  </div>
                  <span className="truncate text-label-xs text-zinc-400 dark:text-zinc-500">
                    {section.desc}
                  </span>
                </div>
                <ul className="divide-y divide-zinc-200/70 dark:divide-white/[0.06]">
                  {section.items.map(renderPluginRow)}
                </ul>
              </div>
            ))}
          </div>
        ) : (
          <ul className="divide-y divide-zinc-200/70 dark:divide-white/[0.06]">
            {visiblePlugins.map(renderPluginRow)}
          </ul>
        )}
      </div>

      {/* 底部操作区：左侧是「另一个入口」（导入本地包），右侧是本模态的唯一主操作。
          取消与添加并排且添加在最后，视线自然落在主操作上。 */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-zinc-200/80 bg-zinc-50/60 px-5 py-3 dark:border-white/[0.08] dark:bg-white/[0.02]">
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onClick={onImportFile}
            disabled={installing}
            className="btn btn-sm btn-secondary gap-1.5 whitespace-nowrap disabled:opacity-50"
          >
            {installing ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
            ) : (
              <PackagePlus className="h-3.5 w-3.5" aria-hidden="true" />
            )}
            {t("plugins.importFile")}
          </button>
          <button
            type="button"
            onClick={onImportFolder}
            disabled={installing}
            className="btn btn-sm btn-secondary gap-1.5 whitespace-nowrap disabled:opacity-50"
          >
            <FolderPlus className="h-3.5 w-3.5" aria-hidden="true" />
            {t("plugins.importFolder")}
          </button>
        </div>
        <div className="flex items-center gap-2">
          <button type="button" onClick={close} className="btn btn-sm btn-secondary">
            {t("common.cancel")}
          </button>
          <button
            type="button"
            onClick={() => void confirm()}
            disabled={selected.size === 0 || busy}
            className="btn btn-sm btn-primary gap-1.5 disabled:opacity-50"
          >
            {selected.size > 0 && <Check className="h-3.5 w-3.5" aria-hidden="true" />}
            {t("plugins.addSelected", { count: selected.size })}
          </button>
        </div>
      </div>
    </Modal>
  );
}
