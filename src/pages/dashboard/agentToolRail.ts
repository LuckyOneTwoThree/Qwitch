// Agent 接入页「订阅工具切换栏」的取值规则。
//
// 抽成纯函数是为了可测：这里决定要不要给某个订阅工具留位置，直接关系到「没导入的
// 订阅资产不要占着切换栏」这条产品约定。

/** 侧栏/切换栏的默认排序（与内置适配器顺序一致）。 */
export const DEFAULT_TOOL_ORDER = [
  "workbuddy",
  "qoder_cn",
  "trae_cn",
  "minimax_code_cn",
  "lobsterai",
  "doubaowork",
  "codearts",
] as const;

export interface ToolRailInput {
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
  for (const id of input.configuredToolIds ?? []) {
    if (id) ids.add(id);
  }

  const rank = (id: string) => {
    const at = DEFAULT_TOOL_ORDER.indexOf(id as (typeof DEFAULT_TOOL_ORDER)[number]);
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
