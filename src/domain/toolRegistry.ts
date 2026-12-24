import { useSyncExternalStore } from "react";
import { t, type MessageKey } from "../i18n";
import type { AdapterManifest, ToolId } from "../types/qwitch";
import { getEgressPlugins, getPluginById, type PluginCatalogEntry } from "./pluginCatalog";

export interface ToolBrandMeta {
  id: string;
  name: string;
  shortTagline: string;
  tagline: string;
  icon?: string;
  accentColor?: string;
}

export interface ApiProviderBrandEntry {
  id: string;
  name: string;
  baseUrl?: string;
  accentColor?: string;
  icon?: string;
}

const apiProviderBrandMap = new Map<string, ApiProviderBrandEntry>();
const apiProviderBrandListeners = new Set<() => void>();
let apiProviderBrandVersion = 0;

/**
 * 品牌注册表的版本号：每次同步递增。
 *
 * 注册表是模块级可变状态，`computeAgentExposedModels` 等纯函数会在内部读它。
 * 记忆化计算（`useMemo`）必须把它声明成依赖，否则厂商改名后暴露模型的名字与
 * 对外 ID 会停在旧值，直到其它依赖恰好变化。
 */
export function getApiProviderBrandVersion(): number {
  return apiProviderBrandVersion;
}

export function subscribeApiProviderBrandRegistry(listener: () => void): () => void {
  apiProviderBrandListeners.add(listener);
  return () => {
    apiProviderBrandListeners.delete(listener);
  };
}

/**
 * 响应式读取品牌注册表版本号。
 *
 * 订阅者可能是被 `memo` 包住的组件：注册表变化时它不会因为父组件重渲染而更新，
 * 只有显式订阅才能拿到新版本号。
 */
export function useApiProviderBrandVersion(): number {
  return useSyncExternalStore(
    subscribeApiProviderBrandRegistry,
    getApiProviderBrandVersion,
    getApiProviderBrandVersion
  );
}

/** 同步用户级 API 厂商展示名，使全应用 `getToolBrandMeta` 与 Agent 暴露名一致展示厂商名而非原始 `api_custom`。 */
export function syncApiProviderBrandRegistry(
  providers: readonly ApiProviderBrandEntry[]
): void {
  // 内容未变时短路：本函数在渲染体里被调用，无条件递增版本号会让每次渲染都通知订阅者。
  const next = new Map<string, ApiProviderBrandEntry>();
  for (const p of providers) {
    if (p.id) next.set(p.id, p);
  }
  if (next.size === apiProviderBrandMap.size) {
    let same = true;
    for (const [id, entry] of next) {
      const prev = apiProviderBrandMap.get(id);
      if (
        !prev ||
        prev.name !== entry.name ||
        prev.baseUrl !== entry.baseUrl ||
        prev.accentColor !== entry.accentColor ||
        prev.icon !== entry.icon
      ) {
        same = false;
        break;
      }
    }
    if (same) return;
  }
  apiProviderBrandMap.clear();
  for (const [id, entry] of next) apiProviderBrandMap.set(id, entry);
  apiProviderBrandVersion += 1;
  if (apiProviderBrandListeners.size > 0) {
    // 注册表会在别的组件渲染期间被同步（`useApiProviderStore` 在渲染体里对齐状态），
    // 同步通知会触发「渲染期间更新其它组件」；推迟到微任务里再通知。
    queueMicrotask(() => {
      for (const listener of apiProviderBrandListeners) listener();
    });
  }
}

/** 判断指定 toolId 是否属于 API 资产（而非内置订阅工具）。 */
export function isApiProviderTool(toolId: string): boolean {
  return apiProviderBrandMap.has(toolId) || toolId.startsWith("api_");
}

/** `minimax_code_cn` -> `minimaxCodeCn`，用于拼内置文案的 i18n key。 */
function toI18nSuffix(id: string): string {
  return id.replace(/_([a-z0-9])/g, (_, char: string) => char.toUpperCase());
}

/** 内置插件的名称/标语仍以 i18n 为单一真相源；缺失时返回 undefined 交给 manifest。 */
function builtinCopy(id: string): { name?: string; short?: string; tagline?: string } {
  const suffix = toI18nSuffix(id);
  const pick = (kind: "name" | "short" | "tagline"): string | undefined => {
    const key = `tools.${suffix}.${kind}`;
    const value = t(key as MessageKey);
    return value === key ? undefined : value;
  };
  return { name: pick("name"), short: pick("short"), tagline: pick("tagline") };
}

/**
 * 给「手上已经拿着 plugin/manifest 对象」的调用方用：
 * 词典优先，词典没这个 id 时返回 undefined，由调用方回落到对象自身的文案。
 * 与 `getToolBrandMeta` 的区别是不依赖全局插件目录，因此单测夹具、目录尚未加载时也成立。
 */
export function getBuiltinCopy(id: string): {
  name?: string;
  short?: string;
  tagline?: string;
} {
  return builtinCopy(id);
}

function isBuiltinTool(
  adapter: AdapterManifest | undefined,
  plugin: PluginCatalogEntry | undefined
): boolean {
  if (plugin) return plugin.source === "builtin";
  return adapter?.isBuiltin ?? true;
}

export function getToolBrandMeta(
  toolId: string,
  adapters?: AdapterManifest[]
): ToolBrandMeta {
  const apiProvider = apiProviderBrandMap.get(toolId);
  if (apiProvider) {
    const displayName = apiProvider.name.trim() || toolId;
    return {
      id: toolId,
      name: displayName,
      shortTagline: `API · ${displayName}`,
      tagline: apiProvider.baseUrl?.trim() || `API · ${displayName}`,
      icon: apiProvider.icon,
      accentColor: apiProvider.accentColor,
    };
  }

  const plugin = getPluginById(toolId);
  const adapter = adapters?.find((item) => item.id === toolId);
  const builtin = isBuiltinTool(adapter, plugin);
  const copy = builtin ? builtinCopy(toolId) : {};
  const brand = plugin?.brand;
  const brandShort = brand?.shortTagline?.trim() || undefined;
  const brandTagline = brand?.tagline?.trim() || undefined;

  return {
    id: toolId,
    name: copy.name ?? plugin?.name ?? adapter?.name ?? toolId,
    shortTagline:
      copy.short ??
      brandShort ??
      (builtin ? t("tools.generic.builtinShort") : t("tools.generic.externalShort")),
    tagline:
      copy.tagline ??
      brandTagline ??
      brandShort ??
      (builtin ? t("tools.generic.builtinTagline") : t("tools.generic.externalTagline")),
    icon: brand?.icon,
    accentColor: brand?.accentColor,
  };
}

/**
 * 后端下发的「暴露模型厂商名」映射（toolId → Rust `tool_display_name`）。
 *
 * 对外模型 ID 的 API 厂商前缀与 `/v1/models` 的 `display_name` 都由后端生成；界面若继续
 * 按 i18n 词典取名，会出现「界面里的厂商名 ≠ 客户端下拉里的厂商名」（如 Codex 订阅 / Codex）。
 * 因此暴露模型相关的展示一律先查这张表，缺失时（浏览器预览、旧快照、单测）才回退 `getToolBrandMeta`。
 */
let exposedVendorNames = new Map<string, string>();
const exposedVendorNameListeners = new Set<() => void>();
let exposedVendorNameVersion = 0;

/** 暴露模型厂商名映射的版本号：内容真正变化时才递增，供 `useMemo` 声明依赖。 */
export function getExposedVendorNameVersion(): number {
  return exposedVendorNameVersion;
}

export function subscribeExposedVendorNames(listener: () => void): () => void {
  exposedVendorNameListeners.add(listener);
  return () => {
    exposedVendorNameListeners.delete(listener);
  };
}

/** 响应式读取暴露模型厂商名映射的版本号（被 `memo` 包住的组件也要显式订阅）。 */
export function useExposedVendorNameVersion(): number {
  return useSyncExternalStore(
    subscribeExposedVendorNames,
    getExposedVendorNameVersion,
    getExposedVendorNameVersion
  );
}

/**
 * 同步后端下发的 toolId → 显示名映射。
 *
 * 内容没变时不递增版本号、不通知：工作区快照每次命令都会重建，避免无谓的重渲染。
 */
export function syncExposedVendorNames(
  names: Record<string, string> | null | undefined
): void {
  const next = new Map<string, string>();
  if (names) {
    for (const [id, name] of Object.entries(names)) {
      const trimmed = name?.trim();
      if (id && trimmed) next.set(id, trimmed);
    }
  }
  if (next.size === exposedVendorNames.size) {
    let same = true;
    for (const [id, name] of next) {
      if (exposedVendorNames.get(id) !== name) {
        same = false;
        break;
      }
    }
    if (same) return;
  }
  exposedVendorNames = next;
  exposedVendorNameVersion += 1;
  if (exposedVendorNameListeners.size > 0) {
    // 同步可能发生在别的组件渲染期间，推迟到微任务再通知。
    queueMicrotask(() => {
      for (const listener of exposedVendorNameListeners) listener();
    });
  }
}

/** 暴露模型里某个厂商的展示名：后端权威名优先，缺失时回退品牌元数据。 */
export function getExposedVendorName(toolId: string): string {
  return exposedVendorNames.get(toolId) ?? getToolBrandMeta(toolId).name;
}

/**
 * 把 `api_custom_<hash>/<model>` 这类 scoped 模型 id 展示成「厂商名/模型」，
 * 避免客户端与界面里出现无法识别的内部哈希；内置厂商与裸模型 id 原样返回。
 */
export function formatModelIdForDisplay(modelId: string): string {
  const slash = modelId.indexOf("/");
  if (slash <= 0) return modelId;
  const prefix = modelId.slice(0, slash);
  if (!isApiProviderTool(prefix)) return modelId;
  return `${getExposedVendorName(prefix)}/${modelId.slice(slash + 1)}`;
}

export interface VisibleToolEntry {
  id: ToolId;
  name: string;
  shortTagline: string;
  tagline: string;
  isBuiltin: boolean;
  /** 是否已添加；正常列表只会返回 true。 */
  added: boolean;
  /** 是否启用；停用插件仍出现在订阅资产页，但不进入 Agent 接入。 */
  enabled: boolean;
}

/**
 * 可见的 Egress 工具列表。
 *
 * 顺序来自后端 `PluginItemDto.order`（内置 manifest 声明顺序 + 外部插件），
 * 不再维护本地 `BUILTIN_TOOL_ORDER`。浏览器预览 / 单元测试没有插件目录时，
 * 退化为适配器返回顺序。
 */
export function getVisibleTools(
  adapters: AdapterManifest[],
  _locale?: string
): VisibleToolEntry[] {
  void _locale;
  const byId = new Map<string, AdapterManifest>();
  for (const adapter of adapters) byId.set(adapter.id, adapter);

  const ordered: string[] = [];
  const seen = new Set<string>();
  const push = (id: string) => {
    if (!seen.has(id)) {
      seen.add(id);
      ordered.push(id);
    }
  };

  const catalogEgress = getEgressPlugins();
  if (catalogEgress.length > 0) {
    // 订阅资产列表认「已添加」：停用只影响 Agent 接入，不应该让账号页消失。
    for (const plugin of catalogEgress) {
      if (plugin.added !== false) push(plugin.id);
    }
  }
  for (const adapter of adapters) push(adapter.id);

  return ordered
    .filter((id) => {
      // 移除（added=false）的插件不再出现在任何列表；停用（enabled=false）仅从 Agent 接入隐藏。
      // 目录里的已添加插件以目录为准：它的适配器可能因停用而不在 adapters 里。
      const plugin = getPluginById(id);
      if (plugin?.added === false) return false;
      if (plugin) {
        // 内置插件即使停用（list_adapters 会过滤掉）也要保留在订阅资产页；
        // 外部插件必须确实提供账号适配器，否则声明式路由插件会变成无法导入的幽灵工具。
        if (plugin.source === "builtin") return true;
        return byId.has(id);
      }
      return adapters.length === 0 || byId.has(id);
    })
    .map((id) => {
      const meta = getToolBrandMeta(id, adapters);
      const adapter = byId.get(id);
      const plugin = getPluginById(id);
      return {
        id,
        name: meta.name,
        shortTagline: meta.shortTagline,
        tagline: meta.tagline,
        isBuiltin: adapter?.isBuiltin ?? plugin?.source === "builtin",
        added: plugin?.added !== false,
        enabled: plugin?.enabled !== false,
      };
    });
}

/** 供筛选器/分组使用的工具展示顺序（仅已启用）；没有目录时返回空数组。 */
export function getToolDisplayOrder(): string[] {
  return getEgressPlugins()
    .filter((plugin) => plugin.added !== false && plugin.enabled)
    .map((plugin) => plugin.id);
}

export function getAgentDisplayName(agentId: string, fallbackName: string): string {
  if (agentId === "claude_code") return t("agents.name.claudeCode");
  if (agentId === "claude_desktop") return t("agents.name.claudeDesktop");
  if (agentId === "codex_desktop") return t("agents.name.codexDesktop");
  if (agentId === "minimax_code") return t("tools.minimaxCode.name");
  return fallbackName;
}
