import { invoke } from "@tauri-apps/api/core";
import { useSyncExternalStore } from "react";
import type { PluginBrand, PluginItemDto, PluginKind, PluginSource } from "../types/plugin";

/**
 * 插件目录的运行时快照。
 *
 * 前端不再维护名称/图标/品牌色/排序表，统一从 `list_plugins_cmd` 读取：
 * - 内置插件的文案仍走 i18n（见 `toolRegistry`）；
 * - 图标、品牌色、排序、能力与思考档位全部来自 manifest。
 */
export interface PluginCatalogEntry {
  id: string;
  name: string;
  kind: PluginKind;
  source: PluginSource;
  order: number;
  brand: PluginBrand;
}

const listeners = new Set<() => void>();

let catalog: PluginCatalogEntry[] = [];
let loadPromise: Promise<void> | null = null;

function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

function publish(next: ReadonlyArray<PluginCatalogEntry>): void {
  catalog = [...next].sort((a, b) => a.order - b.order || a.id.localeCompare(b.id));
  for (const listener of listeners) listener();
}

export function getPluginCatalog(): PluginCatalogEntry[] {
  return catalog;
}

export function getPluginById(id: string): PluginCatalogEntry | undefined {
  return catalog.find((plugin) => plugin.id === id);
}

export function getEgressPlugins(): PluginCatalogEntry[] {
  return catalog.filter((plugin) => plugin.kind === "egress" || plugin.kind === "hybrid");
}

export function getIngressPlugins(): PluginCatalogEntry[] {
  return catalog.filter((plugin) => plugin.kind === "ingress" || plugin.kind === "hybrid");
}

/** 内置 Egress 的展示顺序（catalog 已按 `order` 排序）。 */
export function getEgressPluginOrder(): string[] {
  return getEgressPlugins().map((plugin) => plugin.id);
}

export function subscribePluginCatalog(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/**
 * 拉取一次插件目录。
 *
 * - Tauri 运行时调用后端命令；
 * - 浏览器预览 / 单元测试传入 `preview` 夹具（生产构建下该参数为空）。
 *
 * 建议在应用首帧渲染前 await，避免组件拿到空目录后不再重算。
 */
export function loadPluginCatalog(preview?: ReadonlyArray<PluginCatalogEntry>): Promise<void> {
  if (loadPromise) return loadPromise;
  if (!isTauriRuntime()) {
    publish(preview ?? []);
    loadPromise = Promise.resolve();
    return loadPromise;
  }
  loadPromise = invoke<PluginItemDto[]>("list_plugins_cmd")
    .then((list) => publish(list))
    .catch((error) => {
      console.error("[Qwitch] 读取插件目录失败:", error);
    });
  return loadPromise;
}

/** 插件安装/启停/删除后同步内存目录，避免其他视图继续使用旧元数据。 */
export function setPluginCatalog(list: ReadonlyArray<PluginCatalogEntry>): void {
  publish(list);
}

export function reloadPluginCatalog(): Promise<void> {
  loadPromise = null;
  return loadPluginCatalog();
}

export function usePluginCatalog(): PluginCatalogEntry[] {
  return useSyncExternalStore(subscribePluginCatalog, getPluginCatalog, getPluginCatalog);
}
