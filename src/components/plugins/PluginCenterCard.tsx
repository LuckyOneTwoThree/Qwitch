import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { setPluginCatalog } from "../../domain/pluginCatalog";
import {
  ArrowDownLeft,
  ArrowUpRight,
  FolderPlus,
  Loader2,
  PackagePlus,
  Puzzle,
  Trash2,
} from "lucide-react";
import type { PluginCapability, PluginItemDto } from "../../types/plugin";
import { isApiProviderToolId } from "../../types/apiProvider";
import { ToolBrandIcon } from "../ToolBrandIcon";
import { AgentBrandIcon, type AgentIconKind } from "../AgentBrandIcon";
import { useI18n } from "../../i18n";

type PluginModuleFilter = "all" | "egress" | "ingress";

export function PluginCenterCard({
  isTauriRuntime,
  onToast,
  onPluginsChanged,
}: {
  isTauriRuntime: boolean;
  onToast: (msg: string, tone?: "success" | "error" | "info") => void;
  onPluginsChanged?: () => void;
}) {
  const { t } = useI18n();
  const transportLabel: Record<PluginItemDto["transport"], string> = {
    builtin: t("plugins.transport.builtin"),
    declarative: t("plugins.transport.declarative"),
    subprocess: t("plugins.transport.subprocess"),
  };
  const [plugins, setPlugins] = useState<PluginItemDto[]>([]);
  const [loading, setLoading] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [installing, setInstalling] = useState(false);
  const [moduleFilter, setModuleFilter] = useState<PluginModuleFilter>("all");

  const loadPlugins = useCallback(async () => {
    if (!isTauriRuntime) return;
    setLoading(true);
    try {
      const list = await invoke<PluginItemDto[]>("list_plugins_cmd");
      setPlugins(list);
      setPluginCatalog(list);
    } catch (e) {
      onToast(String(e), "error");
    } finally {
      setLoading(false);
    }
  }, [isTauriRuntime, onToast]);

  useEffect(() => {
    void loadPlugins();
  }, [loadPlugins]);

  const handleInstallPath = async (sourcePath: string | null) => {
    if (!sourcePath) return;
    setInstalling(true);
    try {
      const installed = await invoke<PluginItemDto>("install_external_plugin_cmd", {
        sourcePath,
      });
      await loadPlugins();
      onPluginsChanged?.();
      onToast(t("plugins.installedToast", { name: installed.name, id: installed.id }), "success");
    } catch (e) {
      const msg = String(e);
      // 后端取消文案随语言变化；取消是用户主动行为，不应弹错误提示。
      const cancelled =
        msg.includes(t("plugins.cancelledText")) ||
        /cancel+ed/i.test(msg) ||
        msg.includes("trust was not granted");
      if (!cancelled) {
        onToast(msg, "error");
      }
    } finally {
      setInstalling(false);
    }
  };

  const handleToggle = async (plugin: PluginItemDto) => {
    setBusyId(plugin.id);
    try {
      const next = await invoke<PluginItemDto[]>("toggle_plugin_cmd", {
        pluginId: plugin.id,
        enabled: !plugin.enabled,
      });
      setPlugins(next);
      setPluginCatalog(next);
      onPluginsChanged?.();
      onToast(
        t("plugins.toggledToast", {
          name: plugin.name,
          state: !plugin.enabled ? t("common.enabled") : t("common.disabled"),
        }),
        "success"
      );
    } catch (e) {
      onToast(String(e), "error");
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
        : plugin.permissions.filter((p) => p !== capability);
      const next = await invoke<PluginItemDto[]>("set_plugin_permissions_cmd", {
        pluginId: plugin.id,
        permissions: nextPermissions,
      });
      setPlugins(next);
      setPluginCatalog(next);
      onPluginsChanged?.();
    } catch (e) {
      onToast(String(e), "error");
    } finally {
      setBusyId(null);
    }
  };

  const handleRemove = async (plugin: PluginItemDto) => {
    setBusyId(plugin.id);
    try {
      const next = await invoke<PluginItemDto[]>("remove_external_plugin_cmd", {
        pluginId: plugin.id,
      });
      setPlugins(next);
      setPluginCatalog(next);
      onPluginsChanged?.();
      onToast(
        plugin.overridesBuiltin
          ? t("plugins.removedOverrideToast", { name: plugin.name })
          : t("plugins.removedToast", { name: plugin.name }),
        "success"
      );
    } catch (e) {
      onToast(String(e), "error");
    } finally {
      setBusyId(null);
    }
  };

  const egressList = plugins.filter((p) => p.kind === "egress" || p.kind === "hybrid");
  const ingressList = plugins.filter((p) => p.kind === "ingress" || p.kind === "hybrid");
  const egressEnabledCount = egressList.filter((p) => p.enabled).length;
  const ingressEnabledCount = ingressList.filter((p) => p.enabled).length;

  const renderGroup = (
    role: "egress" | "ingress",
    title: string,
    subtitle: string,
    items: PluginItemDto[],
    enabledCount: number
  ) => {
    const isEgress = role === "egress";
    const DirectionIcon = isEgress ? ArrowUpRight : ArrowDownLeft;

    return (
      <section
        className={`mt-4 rounded-2xl border p-3.5 ${
          isEgress
            ? "border-emerald-500/20 bg-emerald-500/[0.03] dark:border-emerald-400/20 dark:bg-emerald-400/[0.03]"
            : "border-indigo-500/20 bg-indigo-500/[0.03] dark:border-indigo-400/20 dark:bg-indigo-400/[0.03]"
        }`}
      >
        <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <span
              className={`grid h-6 w-6 place-items-center rounded-lg ${
                isEgress
                  ? "bg-emerald-500/15 text-emerald-700 dark:bg-emerald-400/20 dark:text-emerald-300"
                  : "bg-indigo-500/15 text-indigo-700 dark:bg-indigo-400/20 dark:text-indigo-300"
              }`}
            >
              <DirectionIcon className="h-3.5 w-3.5" aria-hidden="true" />
            </span>
            <div>
              <div className="text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                {title}
              </div>
              <div className="text-[11px] text-zinc-500 dark:text-zinc-400">{subtitle}</div>
            </div>
          </div>
          <span
            className={`rounded-full px-2 py-0.5 text-[11px] font-medium tabular-nums ${
              isEgress
                ? "bg-emerald-500/12 text-emerald-700 dark:bg-emerald-400/15 dark:text-emerald-300"
                : "bg-indigo-500/12 text-indigo-700 dark:bg-indigo-400/15 dark:text-indigo-300"
            }`}
          >
            {t("plugins.enabledCount", { enabled: enabledCount, total: items.length })}
          </span>
        </div>

        <div className="grid grid-cols-1 gap-2 @md:grid-cols-2">
          {items.map((p) => {
            const isApiAsset = isEgress && isApiProviderToolId(p.id);
            const isExternalEgress = isEgress && p.source === "external";
            return (
              <div
                key={`${role}-${p.id}`}
                className="flex flex-col gap-1.5 rounded-xl border border-zinc-200/80 bg-white/85 px-3 py-2.5 text-xs dark:border-white/[0.08] dark:bg-zinc-900/70"
              >
                <div className="flex items-center justify-between gap-2.5">
                  <div className="flex min-w-0 items-center gap-2.5">
                  {isEgress ? (
                    <ToolBrandIcon toolId={p.id} size="sm" decorative />
                  ) : (
                    <AgentBrandIcon agentId={p.id as AgentIconKind} size="sm" decorative />
                  )}
                  <div className="min-w-0">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="truncate font-semibold text-zinc-900 dark:text-zinc-100">
                        {p.name}
                      </span>
                      <span className="rounded bg-zinc-100 px-1.5 py-0.5 text-[10px] text-zinc-600 dark:bg-zinc-800 dark:text-zinc-300">
                        {transportLabel[p.transport]}
                      </span>
                      {isApiAsset && (
                        <span className="rounded bg-sky-500/12 px-1.5 py-0.5 text-[10px] text-sky-700 dark:bg-sky-400/15 dark:text-sky-300">
                          {t("plugins.apiAssetBadge")}
                        </span>
                      )}
                      {p.source === "external" && (
                        <span className="rounded bg-violet-500/12 px-1.5 py-0.5 text-[10px] text-violet-700 dark:bg-violet-400/15 dark:text-violet-300">
                          {t("plugins.externalBadge")}
                        </span>
                      )}
                      {p.overridesBuiltin && (
                        <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] text-amber-700 dark:text-amber-300">
                          {t("plugins.overridesBadge")}
                        </span>
                      )}
                    </div>
                    <div className="mt-0.5 truncate text-[11px] text-zinc-500 dark:text-zinc-400">
                      {p.id} · v{p.version}
                      {p.wireProtocols.length > 0 ? ` · ${p.wireProtocols.join(", ")}` : ""}
                      {p.pinnedHash ? ` · #${p.pinnedHash.slice(0, 8)}` : ""}
                    </div>
                  </div>
                </div>

                <div className="flex shrink-0 items-center gap-2">
                  {p.source === "external" && (
                    <button
                      type="button"
                      disabled={busyId === p.id}
                      onClick={() => void handleRemove(p)}
                      title={
                        p.overridesBuiltin
                          ? t("plugins.restoreBuiltinTitle")
                          : t("plugins.uninstallTitle")
                      }
                      className="inline-flex items-center gap-1 rounded-lg border border-rose-500/25 bg-rose-500/8 px-2 py-1 text-[11px] text-rose-700 hover:bg-rose-500/15 disabled:opacity-50 dark:text-rose-300"
                    >
                      <Trash2 className="h-3 w-3" aria-hidden="true" />
                      {p.overridesBuiltin ? t("plugins.restoreBuiltin") : t("plugins.uninstall")}
                    </button>
                  )}
                  <button
                    type="button"
                    role="switch"
                    aria-checked={p.enabled}
                    aria-label={t("plugins.toggleAria", {
                      action: p.enabled ? t("plugins.actionDisable") : t("plugins.actionEnable"),
                      name: p.name,
                    })}
                    disabled={busyId === p.id}
                    onClick={() => void handleToggle(p)}
                    className={`relative h-5 w-9 shrink-0 rounded-full transition disabled:opacity-50 ${
                      p.enabled ? "bg-emerald-500" : "bg-zinc-300 dark:bg-zinc-600"
                    }`}
                  >
                    <span
                      className={`absolute top-0.5 h-4 w-4 rounded-full bg-white transition-[left] duration-150 ease-[var(--ease-soft)] ${
                        p.enabled ? "left-4.5" : "left-0.5"
                      }`}
                    />
                  </button>
                </div>
                </div>
                {isExternalEgress && (
                  <div className="flex flex-wrap items-center gap-x-3 gap-y-1 border-t border-dashed border-zinc-200/70 pt-1.5 text-[11px] text-zinc-500 dark:border-white/[0.06] dark:text-zinc-400">
                    <span>{t("plugins.permissionsLabel")}</span>
                    {(
                      [
                        ["client_switch", t("plugins.permission.client_switch")],
                        ["daily_claim", t("plugins.permission.daily_claim")],
                      ] as const
                    ).map(([capability, label]) => {
                      const granted = p.permissions.includes(capability);
                      return (
                        <label key={capability} className="inline-flex items-center gap-1">
                          <input
                            type="checkbox"
                            className="accent-sky-500"
                            checked={granted}
                            disabled={busyId === p.id}
                            onChange={() => void handlePermission(p, capability, !granted)}
                          />
                          {label}
                        </label>
                      );
                    })}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      </section>
    );
  };

  return (
    <div className="surface-card p-5 @lg:col-span-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div>
          <div className="flex items-center gap-2 text-sm font-semibold">
            <Puzzle className="h-4 w-4 text-sky-500" aria-hidden="true" />
            {t("plugins.centerTitle")}
          </div>
          <p className="mt-1 text-xs text-zinc-600 dark:text-zinc-400">
            {t("plugins.centerDesc")}
          </p>
        </div>

        {isTauriRuntime && (
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              disabled={installing}
              onClick={async () => {
                try {
                  const picked = await invoke<string | null>("pick_file", {
                    extensions: ["zip", "json"],
                  });
                  await handleInstallPath(picked);
                } catch (e) {
                  onToast(String(e), "error");
                }
              }}
              className="btn btn-sm btn-primary gap-1.5 whitespace-nowrap disabled:opacity-50"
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
              disabled={installing}
              onClick={async () => {
                try {
                  const picked = await invoke<string | null>("pick_folder", {});
                  await handleInstallPath(picked);
                } catch (e) {
                  onToast(String(e), "error");
                }
              }}
              className="btn btn-sm btn-secondary gap-1.5 whitespace-nowrap disabled:opacity-50"
            >
              <FolderPlus className="h-3.5 w-3.5" aria-hidden="true" />
              {t("plugins.importFolder")}
            </button>
          </div>
        )}
      </div>

      {!isTauriRuntime ? (
        <p className="mt-3 text-xs text-zinc-500 dark:text-zinc-400">
          {t("plugins.previewNotice")}
        </p>
      ) : loading && plugins.length === 0 ? (
        <div className="mt-3 flex items-center gap-2 text-xs text-zinc-500">
          <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
          {t("plugins.loading")}
        </div>
      ) : (
        <>
          <div className="mt-3 flex flex-wrap items-center gap-1.5">
            {(
              [
                { id: "all", label: t("plugins.filterAll", { count: plugins.length }) },
                { id: "egress", label: t("plugins.filterEgress", { count: egressList.length }) },
                { id: "ingress", label: t("plugins.filterIngress", { count: ingressList.length }) },
              ] as const
            ).map((tab) => {
              const active = moduleFilter === tab.id;
              return (
                <button
                  key={tab.id}
                  type="button"
                  onClick={() => setModuleFilter(tab.id)}
                  className={`rounded-lg px-2.5 py-1 text-xs font-medium transition ${
                    active
                      ? "bg-zinc-900 text-white dark:bg-zinc-100 dark:text-zinc-900"
                      : "bg-zinc-100 text-zinc-600 hover:text-zinc-900 dark:bg-white/[0.06] dark:text-zinc-300"
                  }`}
                >
                  {tab.label}
                </button>
              );
            })}
          </div>
          {(moduleFilter === "all" || moduleFilter === "egress") &&
            renderGroup(
              "egress",
              t("plugins.egressTitle"),
              t("plugins.egressSubtitle"),
              egressList,
              egressEnabledCount
            )}
          {(moduleFilter === "all" || moduleFilter === "ingress") &&
            renderGroup(
              "ingress",
              t("plugins.ingressTitle"),
              t("plugins.ingressSubtitle"),
              ingressList,
              ingressEnabledCount
            )}
        </>
      )}
    </div>
  );
}
