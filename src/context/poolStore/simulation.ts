import { t } from "../../i18n";
import { UPSTREAM_MODEL_OPTIONS } from "../../domain/poolDomain";
import type {
  AccountPool,
  PoolMember,
  RoutingTraceItem,
  TargetAgentId,
  WireProtocolKind,
} from "../../types/pool";

export const FALLBACK_EMPTY_TRACE: RoutingTraceItem = {
  id: "fallback-empty-trace",
  timestamp: "",
  agentId: "dsh",
  poolId: "fallback-empty-pool",
  get poolName() {
    return t("pool.label.unnamedPool");
  },
  incomingProtocol: "openai_chat",
  upstreamProtocol: "openai_chat",
  requestedModel: "",
  finalAccountLabel: "",
  finalToolId: "",
  finalModel: "",
  status: "failed",
  cacheAffinityHit: false,
  ttftMs: 0,
  totalTokens: 0,
  attempts: [],
};

export function getAgentIncomingProtocol(agentId: TargetAgentId): WireProtocolKind {
  switch (agentId) {
    case "codex_desktop":
      return "openai_responses";
    case "claude_code":
    case "claude_desktop":
      return "anthropic_messages";
    case "dsh":
    case "opencode":
    case "mimo":
    case "hermes":
      return "openai_chat";
    case "zcode":
      return "anthropic_messages";
    default:
      return "openai_chat";
  }
}

export function getUpstreamModelProtocol(toolId: string, modelId: string): WireProtocolKind {
  const opts = UPSTREAM_MODEL_OPTIONS[toolId] ?? [];
  const found = opts.find((o) => o.id === modelId);
  if (found) return found.protocol;
  return toolId === "minimax_code_cn" ? "anthropic_messages" : "openai_chat";
}

export function formatTimeHms(d: Date): string {
  return [d.getHours(), d.getMinutes(), d.getSeconds()]
    .map((n) => String(n).padStart(2, "0"))
    .join(":");
}

/**
 * 在同一梯队内排序：
 * - `quota_first`（同工具水位优先）：不同工具严守成员初始顺位，同工具多账号之间按剩余水位降序择优；
 * - `round_robin`：按请求计数轮转最高可用梯队；
 * - `drain` / `order`：严守优先级。
 */
export function sortMembersInTier(
  tierMembers: PoolMember[],
  strategy: AccountPool["strategy"],
  todayRequests: number
): PoolMember[] {
  const byPriority = [...tierMembers].sort((a, b) => a.priority - b.priority);
  if (byPriority.length <= 1) return byPriority;

  if (strategy === "quota_first") {
    const firstPriorityByTool = new Map<string, number>();
    for (const m of byPriority) {
      if (!firstPriorityByTool.has(m.toolId)) {
        firstPriorityByTool.set(m.toolId, m.priority);
      }
    }
    return [...byPriority].sort((a, b) => {
      if (a.toolId === b.toolId) {
        const sortDiff =
          (b.quotaSortValue ?? b.quotaPercent) - (a.quotaSortValue ?? a.quotaPercent);
        if (sortDiff !== 0) return sortDiff;
        return b.quotaPercent - a.quotaPercent || a.priority - b.priority;
      }
      return (
        (firstPriorityByTool.get(a.toolId) ?? a.priority) -
        (firstPriorityByTool.get(b.toolId) ?? b.priority)
      );
    });
  }

  if (strategy === "round_robin") {
    const offset = todayRequests % byPriority.length;
    return [...byPriority.slice(offset), ...byPriority.slice(0, offset)];
  }

  return byPriority;
}
