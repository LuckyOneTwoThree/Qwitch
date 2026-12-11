import type { AccountPool, AgentBinding, TargetAgentId } from "../types/pool";
import {
  buildClaudeModelAlias,
  formatScopedModelId,
  splitScopedModelId,
  syncPoolModelPolicies,
} from "../data/mockPoolData";

export type PendingModelWrite = {
  kind?: "agent" | "plan";
  agentId?: TargetAgentId;
  poolId?: string;
  toolId: string;
  modelIds: string[];
  defaultModelKey: string | null;
  message: string;
  /** 批量操作（全部订阅）时不逐条弹 Toast，由调用方汇总成一条 */
  silent?: boolean;
  /** 显式单工具勾选时同步重新启用被禁用过的模型 */
  enableListed?: boolean;
};

/**
 * 把「某工具的模型方案」写进号池快照：成员开放模型 + 池级模型策略。
 *
 * 乐观更新（勾选即时生效）与「后端快照回流后重放未落库改动」必须用同一套逻辑，
 * 否则两处会算出不同的 supportedModels / modelPolicies。
 */
export function applyToolModelPlanToPool(
  pool: AccountPool,
  toolId: string,
  scopedModelIds: string[],
  enableListed = false
): AccountPool {
  const nextMembers = pool.members.map((m) =>
    m.toolId === toolId ? { ...m, supportedModels: scopedModelIds } : m
  );
  const existingPolicies = pool.modelPolicies.filter(
    (mp) => splitScopedModelId(mp.modelId).toolId !== toolId
  );
  const toolPolicies = scopedModelIds.map((scopedId) => {
    const prev = pool.modelPolicies.find((mp) => mp.modelId === scopedId);
    // 批量/同步写入时保留用户设置的 enabled；显式单工具勾选时允许重新启用。
    return prev
      ? enableListed
        ? { ...prev, enabled: true }
        : prev
      : {
          modelId: scopedId,
          enabled: true,
          fallbackModelId: null,
          claudeAliasId: buildClaudeModelAlias(pool.slug, scopedId),
        };
  });
  return {
    ...pool,
    members: nextMembers,
    modelPolicies: syncPoolModelPolicies(pool.slug, nextMembers, [
      ...existingPolicies,
      ...toolPolicies,
    ]),
  };
}

/**
 * 「改了某个 Agent 的模型方案」之后，这个 Agent 的绑定状态应该是什么。
 *
 * 只有一种情况不是 `bound`：客户端**正在运行**、且这类改动必须重启客户端才生效
 * （模型目录 / 网关地址写死在配置文件里，运行中的客户端不会重新读）。
 * 这种情况下必须如实标成「待重启生效」，否则用户会以为改动已经落地，
 * 而运行中的客户端还在用旧配置 —— 表现就是「勾了没反应」。
 *
 * 注意：**不能**因为原状态是 `drifted` 就一律判成 `bound`：
 * 「漂移已修复」和「需要重启才生效」是两件事。
 */
export function resolveBindingStatusAfterModelChange(
  binding: Pick<AgentBinding, "status" | "running" | "requiresRestartOnGatewayChange">
): AgentBinding["status"] {
  const needsRestart = binding.running && binding.requiresRestartOnGatewayChange === true;
  // 旧实现里有一层「原状态是 drifted → 直接判 bound」的特判，
  // 那一层正是「改了模型却没提示要重启」的来源，已经去掉。
  return needsRestart ? "needs_restart" : "bound";
}

/**
 * 把「尚未落库」的模型勾选重放到后端快照上。
 *
 * 背景：模型勾选走 250ms 防抖，勾选后界面先做乐观更新，再延迟下发。
 * 这期间若发生一次 workspace 刷新（事件回流、模型探测回流、启动首刷…），
 * 后端快照会**整份**覆盖 pools/agentBindings，把还没落库的勾选抹掉。
 * 用户于是看到「勾了两个模型，实际只生效一个」——而且被抹掉的那次点击
 * 之后再也不会下发（后写覆盖先写，同 (agent,tool) 只留最后一次）。
 */
export function reapplyPendingModelWrites(
  pools: AccountPool[],
  bindings: AgentBinding[],
  pending: Map<string, PendingModelWrite>
): AccountPool[] {
  if (pending.size === 0) return pools;
  let out = pools;
  for (const write of pending.values()) {
    const poolId =
      write.kind === "plan"
        ? write.poolId
        : bindings.find((b) => b.agentId === write.agentId)?.mountedPoolIds?.[0];
    if (!poolId) continue;
    const scoped = write.modelIds.map((bare) => formatScopedModelId(write.toolId, bare));
    out = out.map((p) =>
      p.id === poolId
        ? applyToolModelPlanToPool(p, write.toolId, scoped, write.enableListed ?? false)
        : p
    );
  }
  return out;
}
