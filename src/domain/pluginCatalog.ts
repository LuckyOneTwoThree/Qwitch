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
  /** 预览夹具可省略；进入目录前会被归一化为 true。 */
  enabled?: boolean;
  /** 预览夹具可省略；进入目录前会被归一化为 true。 */
  added?: boolean;
  /** 兼容字段：Egress 取出口位次，Ingress-only 取入口位次。 */
  order: number;
  /** 出口方向的用户排序位次；缺省时回退到 order。 */
  egressOrder?: number;
  /** 入口方向的用户排序位次；缺省时回退到 order。 */
  ingressOrder?: number;
  /** 协议声明（纯合规不路由订阅为空数组）。 */
  wireProtocols?: ReadonlyArray<string>;
  brand: PluginBrand;
}

function normalizeEntry(entry: PluginCatalogEntry | PluginItemDto): PluginCatalogEntry {
  const order = entry.order ?? 0;
  return {
    id: entry.id,
    name: entry.name,
    kind: entry.kind,
    source: entry.source,
    enabled: entry.enabled ?? true,
    added: entry.added ?? true,
    order,
    egressOrder: entry.egressOrder ?? order,
    ingressOrder: entry.ingressOrder ?? order,
    wireProtocols: entry.wireProtocols,
    brand: entry.brand ?? { shortTagline: "" },
  };
}

const listeners = new Set<() => void>();

let catalog: PluginCatalogEntry[] = [];
let hasCatalogSnapshot = false;
let loadPromise: Promise<void> | null = null;

function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

function publish(next: ReadonlyArray<PluginCatalogEntry | PluginItemDto>): void {
  catalog = next
    .map(normalizeEntry)
    .sort((a, b) => a.order - b.order || a.id.localeCompare(b.id));
  hasCatalogSnapshot = true;
  for (const listener of listeners) listener();
}

export function hasPluginCatalogSnapshot(): boolean {
  return hasCatalogSnapshot;
}

export function getPluginCatalog(): PluginCatalogEntry[] {
  return catalog;
}

/** 账号表历史别名归一（与后端 `providers::canonical_id` 保持同一张表）。 */
const TOOL_ID_ALIASES: Record<string, string> = {
  trae: "trae_cn",
  qoder: "qoder_cn",
};

export function canonicalToolId(toolId: string): string {
  return TOOL_ID_ALIASES[toolId] ?? toolId;
}

export function getPluginById(id: string): PluginCatalogEntry | undefined {
  const canonical = canonicalToolId(id);
  return catalog.find((plugin) => plugin.id === canonical);
}

export function getEgressPlugins(): PluginCatalogEntry[] {
  return catalog
    .filter((plugin) => plugin.kind === "egress" || plugin.kind === "hybrid")
    .sort(
      (a, b) =>
        (a.egressOrder ?? a.order) - (b.egressOrder ?? b.order) ||
        a.id.localeCompare(b.id)
    );
}

export function getIngressPlugins(): PluginCatalogEntry[] {
  return catalog
    .filter((plugin) => plugin.kind === "ingress" || plugin.kind === "hybrid")
    .sort(
      (a, b) =>
        (a.ingressOrder ?? a.order) - (b.ingressOrder ?? b.order) ||
        a.id.localeCompare(b.id)
    );
}

/** Egress 的展示顺序（按出口方向的用户排序）。 */
export function getEgressPluginOrder(): string[] {
  return getEgressPlugins().map((plugin) => plugin.id);
}

/** Ingress 的展示顺序（按入口方向的用户排序）。 */
export function getIngressPluginOrder(): string[] {
  return getIngressPlugins().map((plugin) => plugin.id);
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
      // 允许后续调用重试：否则启动期一次失败会让目录永久为空，
      // 依赖插件元数据的视图只能退回兜底数据。
      loadPromise = null;
    });
  return loadPromise;
}

/** 插件安装/启停/删除后同步内存目录，避免其他视图继续使用旧元数据。 */
export function setPluginCatalog(list: ReadonlyArray<PluginCatalogEntry | PluginItemDto>): void {
  publish(list);
}

export function reloadPluginCatalog(): Promise<void> {
  loadPromise = null;
  return loadPluginCatalog();
}

export function usePluginCatalog(): PluginCatalogEntry[] {
  return useSyncExternalStore(subscribePluginCatalog, getPluginCatalog, getPluginCatalog);
}

export function useHasPluginCatalogSnapshot(): boolean {
  return useSyncExternalStore(
    subscribePluginCatalog,
    hasPluginCatalogSnapshot,
    hasPluginCatalogSnapshot
  );
}
