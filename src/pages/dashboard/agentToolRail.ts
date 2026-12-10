// Agent 接入页「订阅工具切换栏」的取值规则。
//
// 抽成纯函数是为了可测：这里决定要不要给某个订阅工具留位置，直接关系到「没导入的
// 订阅资产不要占着切换栏」这条产品约定。

import { getEgressPluginOrder, getPluginById } from "../../domain/pluginCatalog";

export interface ToolRailInput {
  /** 工具展示顺序；缺省读取插件目录（内置 manifest 声明顺序 + 外部插件）。 */
  toolOrder?: ReadonlyArray<string>;
  /** 有上游账号的订阅工具（每个账号算一次） */
  candidateToolIds: ReadonlyArray<string>;
  /** 已启用、且配有 Key 的 API 厂商 id */
  enabledApiProviderIds?: ReadonlyArray<string>;
  /** 当前 Agent 已经配过模型的工具：账号被删也要留着，否则清不掉残留配置 */
  configuredToolIds?: ReadonlyArray<string>;
}

/**
 * 切换栏里要出现的工具，按「有账号的在前、内置顺序在后、其余按字母」排序。
 *
 * 注意这里**不**从内置工具全集出发：没导入的订阅工具不该占位置，它们的模型列表
 * 指向的是静态兜底目录，选了也没有账号可以路由。
 */
export function buildToolRailIds(input: ToolRailInput): string[] {
  const counts = new Map<string, number>();
  for (const toolId of input.candidateToolIds) {
    if (!toolId) continue;
    counts.set(toolId, (counts.get(toolId) ?? 0) + 1);
  }
  const ids = new Set<string>(counts.keys());
  for (const id of input.enabledApiProviderIds ?? []) {
    if (id) ids.add(id);
  }

  // 插件被移除或停用后，或纯合规非网关路由订阅（wireProtocols 为空）不再展示。
  for (const id of Array.from(ids)) {
    const plugin = getPluginById(id);
    if (!plugin) continue;
    const isComplianceNonRoutable =
      (plugin.kind === "egress" || plugin.kind === "hybrid") &&
      Array.isArray(plugin.wireProtocols) &&
      plugin.wireProtocols.length === 0;
    if (plugin.added === false || plugin.enabled === false || isComplianceNonRoutable) {
      ids.delete(id);
    }
  }

  // 已配置模型的工具必须保留：即使账号被删、插件被停用/移除，也要让用户能在
  // 切换栏里清理 Agent 中残留的模型配置。因此这一来源不参与上面的过滤。
  for (const id of input.configuredToolIds ?? []) {
    if (id) ids.add(id);
  }

  const order = input.toolOrder ?? getEgressPluginOrder();
  const rank = (id: string) => {
    const at = order.indexOf(id);
    return at === -1 ? Number.MAX_SAFE_INTEGER : at;
  };

  return Array.from(ids).sort((a, b) => {
    const ca = counts.get(a) ?? 0;
    const cb = counts.get(b) ?? 0;
    if ((ca > 0) !== (cb > 0)) return ca > 0 ? -1 : 1;
    const ra = rank(a);
    const rb = rank(b);
    if (ra !== rb) return ra - rb;
    return a.localeCompare(b);
  });
}
