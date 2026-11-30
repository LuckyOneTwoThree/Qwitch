import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  ArrowDownLeft,
  ArrowUpRight,
  FolderPlus,
  Loader2,
  PackagePlus,
  Puzzle,
  Trash2,
} from "lucide-react";
import type { PluginItemDto } from "../../types/plugin";
import { isApiProviderToolId } from "../../types/apiProvider";
import { ToolBrandIcon } from "../ToolBrandIcon";
import { AgentBrandIcon, type AgentIconKind } from "../AgentBrandIcon";

const TRANSPORT_LABEL: Record<PluginItemDto["transport"], string> = {
  builtin: "内置",
  declarative: "声明式",
  subprocess: "子进程",
};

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
      onToast(`已安装插件 ${installed.name} (${installed.id})`, "success");
    } catch (e) {
      const msg = String(e);
      if (!msg.includes("已取消")) {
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
      onPluginsChanged?.();
      onToast(`${plugin.name} 已${!plugin.enabled ? "启用" : "停用"}`, "success");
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
      onPluginsChanged?.();
      onToast(
        plugin.overridesBuiltin
          ? `已卸载外部覆盖，${plugin.name} 已恢复为官方内置版本`
          : `已卸载外部插件 ${plugin.name}`,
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
            已启用 {enabledCount} / {items.length}
          </span>
        </div>

        <div className="grid grid-cols-1 gap-2 @md:grid-cols-2">
          {items.map((p) => {
            const isApiAsset = isEgress && isApiProviderToolId(p.id);
            return (
              <div
                key={`${role}-${p.id}`}
                className="flex items-center justify-between gap-2.5 rounded-xl border border-zinc-200/80 bg-white/85 px-3 py-2.5 text-xs dark:border-white/[0.08] dark:bg-zinc-900/70"
              >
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
                        {TRANSPORT_LABEL[p.transport]}
                      </span>
                      {isApiAsset && (
                        <span className="rounded bg-sky-500/12 px-1.5 py-0.5 text-[10px] text-sky-700 dark:bg-sky-400/15 dark:text-sky-300">
                          API 资产
                        </span>
                      )}
                      {p.source === "external" && (
                        <span className="rounded bg-violet-500/12 px-1.5 py-0.5 text-[10px] text-violet-700 dark:bg-violet-400/15 dark:text-violet-300">
                          外部
                        </span>
                      )}
                      {p.overridesBuiltin && (
                        <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] text-amber-700 dark:text-amber-300">
                          覆盖内置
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
                      title={p.overridesBuiltin ? "卸载覆盖并恢复官方内置" : "卸载外部插件"}
                      className="inline-flex items-center gap-1 rounded-lg border border-rose-500/25 bg-rose-500/8 px-2 py-1 text-[11px] text-rose-700 hover:bg-rose-500/15 disabled:opacity-50 dark:text-rose-300"
                    >
                      <Trash2 className="h-3 w-3" aria-hidden="true" />
                      {p.overridesBuiltin ? "恢复内置" : "卸载"}
                    </button>
                  )}
                  <button
                    type="button"
                    role="switch"
                    aria-checked={p.enabled}
                    aria-label={`${p.enabled ? "停用" : "启用"}插件 ${p.name}`}
                    disabled={busyId === p.id}
                    onClick={() => void handleToggle(p)}
                    className={`relative h-5 w-9 shrink-0 rounded-full transition disabled:opacity-50 ${
                      p.enabled ? "bg-emerald-500" : "bg-zinc-300 dark:bg-zinc-600"
                    }`}
                  >
                    <span
                      className={`absolute top-0.5 h-4 w-4 rounded-full bg-white transition-all ${
                        p.enabled ? "left-4.5" : "left-0.5"
                      }`}
                    />
                  </button>
                </div>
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
            双端插件中心（出口订阅 + 入口 Agent）
          </div>
          <p className="mt-1 text-xs text-zinc-600 dark:text-zinc-400">
            内置工具与 Agent 均已插件化，可随时停用或导入自定义插件（支持 .zip、声明式 .json 或目录）。
          </p>
        </div>

        {isTauriRuntime && (
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              disabled={installing}
              onClick={async () => {
                const picked = await invoke<string | null>("pick_file", {
                  extensions: ["zip", "json"],
                });
                await handleInstallPath(picked);
              }}
              className="btn btn-sm btn-primary gap-1.5 whitespace-nowrap disabled:opacity-50"
            >
              {installing ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
              ) : (
                <PackagePlus className="h-3.5 w-3.5" aria-hidden="true" />
              )}
              导入 .zip / .json
            </button>
            <button
              type="button"
              disabled={installing}
              onClick={async () => {
                const picked = await invoke<string | null>("pick_folder", {});
                await handleInstallPath(picked);
              }}
              className="btn btn-sm btn-secondary gap-1.5 whitespace-nowrap disabled:opacity-50"
            >
              <FolderPlus className="h-3.5 w-3.5" aria-hidden="true" />
              导入目录
            </button>
          </div>
        )}
      </div>

      {!isTauriRuntime ? (
        <p className="mt-3 text-xs text-zinc-500 dark:text-zinc-400">
          当前处于浏览器预览模式，插件安装与动态启停请在桌面端运行。
        </p>
      ) : loading && plugins.length === 0 ? (
        <div className="mt-3 flex items-center gap-2 text-xs text-zinc-500">
          <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
          正在加载插件清单…
        </div>
      ) : (
        <>
          <div className="mt-3 flex flex-wrap items-center gap-1.5">
            {(
              [
                { id: "all", label: `全部 (${plugins.length})` },
                { id: "egress", label: `出口插件 (${egressList.length})` },
                { id: "ingress", label: `入口插件 (${ingressList.length})` },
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
              "出口插件 · 上游订阅与 API 通道",
              "负责向上游厂商转发推理请求与模型探测（停用后对应渠道立即退出号池调度）",
              egressList,
              egressEnabledCount
            )}
          {(moduleFilter === "all" || moduleFilter === "ingress") &&
            renderGroup(
              "ingress",
              "入口插件 · Agent 客户端接入",
              "负责为本机编程工具与桌面 Agent 生成网关配置与热切凭据",
              ingressList,
              ingressEnabledCount
            )}
        </>
      )}
    </div>
  );
}
