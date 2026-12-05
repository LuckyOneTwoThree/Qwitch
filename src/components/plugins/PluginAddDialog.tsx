import { useEffect, useMemo, useState } from "react";
import { FolderPlus, Loader2, PackagePlus, Search, Trash2, X } from "lucide-react";
import { useI18n } from "../../i18n";
import type { PluginItemDto } from "../../types/plugin";
import { AgentBrandIcon, type AgentIconKind } from "../AgentBrandIcon";
import { ToolBrandIcon } from "../ToolBrandIcon";
import { Modal } from "../ui/Modal";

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
  const [selected, setSelected] = useState<Set<string>>(new Set());

  // 父组件在「清理残留数据」等场景会直接关闭弹窗而不走 close()，
  // 这里兜底清空搜索与勾选，避免下次打开看到上一次的陈旧状态。
  useEffect(() => {
    if (!open) {
      setQuery("");
      setSelected(new Set());
    }
  }, [open]);

  const available = useMemo(() => {
    const q = query.trim().toLowerCase();
    return plugins
      .filter((plugin) => plugin.added === false)
      .filter((plugin) => {
        if (!q) return true;
        return [plugin.name, plugin.id, plugin.brand.shortTagline]
          .join(" ")
          .toLowerCase()
          .includes(q);
      });
  }, [plugins, query]);

  const close = () => {
    setQuery("");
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

  return (
    <Modal
      open={open}
      onClose={close}
      labelledBy="plugin-add-title"
      maxWidthClass="max-w-2xl"
      flush
    >
      <div className="flex items-start justify-between gap-3 border-b border-zinc-200/80 px-5 py-4 dark:border-white/[0.08]">
        <div>
          <h3
            id="plugin-add-title"
            className="text-sm font-semibold text-zinc-900 dark:text-zinc-100"
          >
            {t("plugins.addDialogTitle")}
          </h3>
          <p className="mt-1 text-xs text-zinc-600 dark:text-zinc-400">
            {t("plugins.addDialogDesc")}
          </p>
        </div>
        <button
          type="button"
          onClick={close}
          className="btn btn-icon btn-ghost shrink-0"
          aria-label={t("confirm.closeAria")}
        >
          <X className="h-4 w-4" aria-hidden="true" />
        </button>
      </div>

      <div className="border-b border-zinc-200/80 px-5 py-3 dark:border-white/[0.08]">
        <div className="relative">
          <Search
            className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-zinc-400"
            aria-hidden="true"
          />
          <input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t("plugins.searchPlaceholder")}
            className="w-full rounded-lg border border-zinc-200 bg-white py-1.5 pl-8 pr-3 text-xs text-zinc-800 outline-none transition focus:border-sky-400 focus:ring-2 focus:ring-sky-500/15 dark:border-white/10 dark:bg-zinc-900 dark:text-zinc-100"
          />
        </div>
      </div>

      <div className="max-h-[360px] overflow-y-auto">
        {available.length === 0 ? (
          <p className="px-5 py-10 text-center text-xs text-zinc-500 dark:text-zinc-400">
            {t("plugins.noAvailable")}
          </p>
        ) : (
          <ul className="divide-y divide-zinc-200/70 dark:divide-white/[0.06]">
            {available.map((plugin) => {
              const checked = selected.has(plugin.id);
              return (
                <li key={plugin.id} className="flex items-center gap-1 pr-2">
                  <label className="flex flex-1 cursor-pointer items-center gap-3 px-5 py-3 transition hover:bg-zinc-50 dark:hover:bg-white/[0.03]">
                    <input
                      type="checkbox"
                      checked={checked}
                      onChange={() => toggle(plugin.id)}
                      className="h-4 w-4 accent-sky-500"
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
                        <span className="truncate text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                          {plugin.name}
                        </span>
                        <span className="rounded bg-zinc-100 px-1.5 py-0.5 text-[10px] text-zinc-500 dark:bg-zinc-800 dark:text-zinc-400">
                          {plugin.kind === "hybrid"
                            ? t("plugins.hybridBadge")
                            : plugin.kind === "ingress"
                              ? t("plugins.kindIngress")
                              : t("plugins.kindEgress")}
                        </span>
                      </div>
                      <p className="mt-0.5 truncate text-[11px] text-zinc-500 dark:text-zinc-400">
                        {plugin.brand.shortTagline || plugin.id} · v{plugin.version}
                      </p>
                    </div>
                  </label>
                  <button
                    type="button"
                    onClick={() => onRequestPurge(plugin)}
                    title={t("plugins.purgeData")}
                    aria-label={t("plugins.purgeData")}
                    className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-zinc-400 transition hover:bg-rose-500/10 hover:text-rose-600 dark:hover:text-rose-400"
                  >
                    <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </div>

      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-zinc-200/80 px-5 py-3 dark:border-white/[0.08]">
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
            className="btn btn-sm btn-primary disabled:opacity-50"
          >
            {t("plugins.addSelected", { count: selected.size })}
          </button>
        </div>
      </div>
    </Modal>
  );
}
