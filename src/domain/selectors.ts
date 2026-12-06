import type {
  AccountSummary,
  AdapterManifest,
  ClaimStatus,
  ClientHostStatus,
  ToolId,
} from "../types/qwitch";
import { getVisibleTools } from "./toolRegistry";
import { isSameCstDay, toCstDayKey } from "./time";
import { isApiProviderToolId } from "../types/apiProvider";
import { t } from "../i18n";

// CST 日界计算已收敛到 domain/time.ts，此处转出以保持既有引用不变。
export { isSameCstDay, toCstDayKey };

export type AccountFilter = "all" | "active_client" | "claimable" | "attention";
export type ClaimActionState =
  | "claimable"
  | "verify_and_claim"
  | "all_claimed"
  | "no_eligible";

export function getEffectiveClaimStatus(acc: AccountSummary): ClaimStatus {
  const raw = acc.latestQuota?.claimStatus;
  if (raw === "unsupported") return "unsupported";

  // 与后端 normalize_daily_claim_status 同口径：仅每日重置型工具
  // 以 lastClaimedAt 今日为权威；Qoder 活动按周期，不做自然日覆盖
  const dailyResetTool =
    acc.toolId === "trae_cn" ||
    acc.toolId === "trae" ||
    acc.toolId === "workbuddy" ||
    acc.toolId === "minimax_code_cn" ||
    acc.toolId === "lobsterai" ||
    acc.toolId === "doubaowork" ||
    acc.toolId === "codearts";
  if (dailyResetTool && acc.lastClaimedAt && isSameCstDay(acc.lastClaimedAt)) {
    return "claimed";
  }

  if (!acc.latestQuota) {
    return "unknown";
  }

  if (raw === "claimed") {
    return isSameCstDay(acc.latestQuota.fetchedAt) || isSameCstDay(acc.lastClaimedAt)
      ? "claimed"
      : "unknown";
  }

  if (raw === "available") {
    return isSameCstDay(acc.latestQuota.fetchedAt) ? "available" : "unknown";
  }

  return "unknown";
}

export function isAccountMissingLocalSnapshot(
  acc: AccountSummary,
  adapters?: AdapterManifest[]
): boolean {
  if (acc.hasLocalSnapshot !== false) return false;
  const adapter = adapters?.find((a) => a.id === acc.toolId);
  if (adapter) return adapter.capabilities.supportsClientSwitch === true;
  return acc.toolId !== "codearts";
}

export function isAccountClaimBlockedByMissingSnapshot(
  acc: AccountSummary,
  adapters?: AdapterManifest[]
): boolean {
  if (acc.hasLocalSnapshot !== false) return false;
  const adapter = adapters?.find((a) => a.id === acc.toolId);
  if (adapter?.capabilities.claimRequiresClientSwitch !== undefined) {
    return adapter.capabilities.claimRequiresClientSwitch;
  }
  return false;
}

export function isAccountNeedingAttention(
  acc: AccountSummary,
  adapters?: AdapterManifest[]
): boolean {
  if (acc.status === "disabled") return false;
  return (
    acc.status === "expired" ||
    acc.status === "risk_paused" ||
    acc.hasApiToken === false ||
    // 注意：claimBlockReason（豆包「今日不可领」）不是「待完善」——那是正常
    // 业务状态，归入这里会让健康账号出现在待完善 KPI 里
    isAccountMissingLocalSnapshot(acc, adapters)
  );
}

export function isAccountHealthyReady(
  acc: AccountSummary,
  adapters?: AdapterManifest[]
): boolean {
  return (
    acc.status === "active" &&
    acc.hasApiToken !== false &&
    !isAccountMissingLocalSnapshot(acc, adapters)
  );
}

export function isAccountClaimable(
  acc: AccountSummary,
  adapters: AdapterManifest[]
): boolean {
  const adapter = adapters.find((a) => a.id === acc.toolId);
  // 与 AccountCard 同口径：适配器未加载时不计入可领
  const supportsClaim = adapter ? adapter.capabilities.supportsDailyClaim : false;
  return (
    supportsClaim &&
    acc.status === "active" &&
    acc.hasApiToken !== false &&
    !isAccountClaimBlockedByMissingSnapshot(acc, adapters) &&
    !isManualClaimBlockedByMissingSnapshot(acc) &&
    !acc.claimBlockReason &&
    getEffectiveClaimStatus(acc) === "available"
  );
}

export function selectScopeAccounts(
  accounts: AccountSummary[],
  activeToolFilter?: ToolId
): AccountSummary[] {
  if (!activeToolFilter) {
    return accounts.filter((a) => !isApiProviderToolId(a.toolId));
  }
  return accounts.filter((a) => a.toolId === activeToolFilter);
}

export interface ClaimCandidateOptions {
  targetIds?: string[];
  toolId?: ToolId;
  /** 「核实并领取」显式流程允许 unknown 进入队列（后端先查后领，Fail-Closed）；
   *  自动巡检保持 false，仅处理 available */
  includeUnknown?: boolean;
}

/**
 * 只支持「手动两级领取」的工具：卡片点领取时先走纯 HTTP（不启动客户端），
 * 失败再引导用户打开客户端手动签到。它们不进批量/自动领取队列——
 * 批量会串行杀/启客户端，打断用户正在做的事，收益远低于干扰。
 */
const MANUAL_CLAIM_ONLY_TOOLS = new Set<ToolId>(["doubaowork"]);

export function isManualClaimOnlyTool(toolId: ToolId): boolean {
  return MANUAL_CLAIM_ONLY_TOOLS.has(toolId);
}

/**
 * 手动领取型工具（豆包）缺本机快照且不在桌面在登：切号拉起客户端必失败，
 * 只能先「补快照」或重新导入本机。
 *
 * 与后端批量冷切的守卫同口径（`scheduler`：!already_active && !has_local_snapshot），
 * 在登账号不需要快照——它本来就在客户端里，直接走纯 HTTP 领取即可。
 */
export function isManualClaimBlockedByMissingSnapshot(acc: AccountSummary): boolean {
  return (
    isManualClaimOnlyTool(acc.toolId) &&
    acc.hasLocalSnapshot === false &&
    !acc.isActiveOnClient
  );
}

/**
 * 自动领取（后台巡检）候选 id。
 *
 * 口径与 [`selectClaimCandidates`] 的「自动巡检」分支一致，但必须**独立**实现：
 * 自动领取是直接 `invoke("claim_daily_batch")`，不经过 `selectClaimCandidates`，
 * 所以手动领取型工具的排除要在这里再写一次——两处口径靠本函数共用同一份判定，
 * 避免「一键领取排除了、自动领取没排除」的分裂。
 */
export function selectAutoClaimCandidateIds(
  accounts: AccountSummary[],
  adapters: AdapterManifest[]
): string[] {
  return accounts
    .filter((acc) => {
      const adapter = adapters.find((a) => a.id === acc.toolId);
      return (
        acc.status === "active" &&
        acc.hasApiToken !== false &&
        !isAccountClaimBlockedByMissingSnapshot(acc, adapters) &&
        // 手动领取型工具（豆包）只能从卡片点「领取」走两级流程，不进自动队列
        !isManualClaimOnlyTool(acc.toolId) &&
        !acc.claimBlockReason &&
        Boolean(adapter?.capabilities.supportsDailyClaim) &&
        getEffectiveClaimStatus(acc) === "available"
      );
    })
    .map((acc) => acc.id);
}

export function selectClaimCandidates(
  accounts: AccountSummary[],
  adapters: AdapterManifest[],
  opts: ClaimCandidateOptions = {}
): AccountSummary[] {
  return accounts.filter((acc) => {
    if (opts.targetIds && !opts.targetIds.includes(acc.id)) return false;
    if (!opts.targetIds && opts.toolId && acc.toolId !== opts.toolId) return false;
    // 手动领取型工具不参与批量/自动领取（见 MANUAL_CLAIM_ONLY_TOOLS 注释）
    if (isManualClaimOnlyTool(acc.toolId)) return false;
    const adapter = adapters.find((a) => a.id === acc.toolId);
    if (
      acc.status !== "active" ||
      acc.hasApiToken === false ||
      !adapter?.capabilities.supportsDailyClaim
    ) {
      return false;
    }
    // 冷切型工具（如豆包工作）如果没有本机快照，冷切必失败——不应纳入批量候选，
    // 否则只会被隔离成「切换失败」。这类账号由 UI 汇总成「需先补快照」引导。
    if (isAccountClaimBlockedByMissingSnapshot(acc, adapters)) {
      return false;
    }
    // 历史遗留：claimBlockReason（豆包「按设备每日一次」阻断）后端已恒为 null，
    // 保留判断只为兼容旧库/旧快照；命中时纳入候选只会白白打一次接口。
    if (acc.claimBlockReason) {
      return false;
    }
    if (opts.targetIds) return true;
    const effectiveClaim = getEffectiveClaimStatus(acc);
    return (
      effectiveClaim === "available" ||
      (opts.includeUnknown === true && effectiveClaim === "unknown")
    );
  });
}

export interface ScopedStats {
  total: number;
  healthyCount: number;
  attentionCount: number;
  disabledCount: number;
  eligibleClaimTotal: number;
  claimableCount: number;
  claimedCount: number;
  unsupportedClaimCount: number;
  unclaimedAuthMissingCount: number;
  /** 需先补本机快照才能冷切领取的账号数（豆包等多账号冷切场景）。 */
  unclaimedSnapshotMissingCount: number;
  /** 历史字段：豆包「今日不可领」阻断数（现已不再产生，恒为 0）。 */
  claimBlockedCount: number;
  /** 只能手动领取（卡片上点领取）的账号数。 */
  manualClaimCount: number;
  /** 「一键领取」真正能覆盖的账号数（= claimableCount - manualClaimCount）。 */
  batchClaimableCount: number;
  unknownClaimCount: number;
  allClaimed: boolean;
  claimActionState: ClaimActionState;
  claimBadgeText: string;
  activeClientsCount: number;
  scopeToolCapacity: number;
  runningClientsCount: number;
  filterCounts: Record<AccountFilter, number>;
}

export function selectScopedStats(
  scopeAccounts: AccountSummary[],
  adapters: AdapterManifest[],
  clientStatuses: Record<string, ClientHostStatus>,
  activeToolFilter?: ToolId
): ScopedStats {
  const visibleTools = getVisibleTools(adapters);
  const targetToolIds = activeToolFilter
    ? [activeToolFilter]
    : visibleTools.map((t) => t.id);

  let healthyCount = 0;
  let attentionCount = 0;
  let disabledCount = 0;
  let eligibleClaimTotal = 0;
  let claimableCount = 0;
  let claimedCount = 0;
  let unsupportedClaimCount = 0;
  let unclaimedAuthMissingCount = 0;
  let unclaimedSnapshotMissingCount = 0;
  let claimBlockedCount = 0;
  let manualClaimCount = 0;
  let unknownClaimCount = 0;
  let activeClientsCount = 0;

  for (const acc of scopeAccounts) {
    if (acc.isActiveOnClient) {
      activeClientsCount += 1;
    }

    if (acc.status === "disabled") {
      disabledCount += 1;
    } else if (isAccountNeedingAttention(acc, adapters)) {
      attentionCount += 1;
    } else {
      healthyCount += 1;
    }

    const adapter = adapters.find((a) => a.id === acc.toolId);
    const supportsClaim = adapter ? adapter.capabilities.supportsDailyClaim : false;

    if (supportsClaim && acc.status === "active") {
      if (acc.hasApiToken === false) {
        unclaimedAuthMissingCount += 1;
      } else if (
        isAccountClaimBlockedByMissingSnapshot(acc, adapters) ||
        // 手动领取型工具缺快照（且非在登）：切号必失败，同样归入「需补快照」，
        // 否则会被算进「待领 / 需手动领取」，点过去按钮却是禁用的。
        isManualClaimBlockedByMissingSnapshot(acc)
      ) {
        // 冷切型工具缺快照：虽已授权，但无法冷切领取，归入「需补快照」而非「待领」，
        // 避免徽标显示「N 待领」却批量领取时全部失败。
        unclaimedSnapshotMissingCount += 1;
      } else if (acc.claimBlockReason) {
        // 历史遗留：claimBlockReason 后端已恒为 null（710010702 是通用兜底码，
        // 不能据此把账号锁一天），本分支当前不可达，保留只为口径完整。
        claimBlockedCount += 1;
      } else {
        const effectiveClaim = getEffectiveClaimStatus(acc);
        if (effectiveClaim === "unsupported") {
          unsupportedClaimCount += 1;
        } else {
          eligibleClaimTotal += 1;
          if (effectiveClaim === "available") {
            claimableCount += 1;
            // 手动领取型工具（豆包）计入「待领」，但不进「一键领取」队列
            if (isManualClaimOnlyTool(acc.toolId)) manualClaimCount += 1;
          } else if (effectiveClaim === "claimed") {
            claimedCount += 1;
          } else {
            unknownClaimCount += 1;
          }
        }
      }
    }
  }

  const batchClaimableCount = Math.max(0, claimableCount - manualClaimCount);
  const allClaimed =
    claimedCount > 0 && claimableCount === 0 && unknownClaimCount === 0;

  let claimActionState: ClaimActionState = "no_eligible";
  if (batchClaimableCount > 0) {
    claimActionState = "claimable";
  } else if (unknownClaimCount > 0) {
    claimActionState = "verify_and_claim";
  } else if (allClaimed) {
    claimActionState = "all_claimed";
  }

  let claimBadgeText = t("claim.badge.none");
  // 顺序按「一键领取能不能覆盖」排：手动领取型工具虽计入 claimableCount，
  // 但批量队列覆盖不到，若先判 claimableCount 会让 claim.badge.manual 永远不可达
  // （manual ⊆ claimable），只剩手动账号时徽标仍写「N 待领」，与按钮消失矛盾。
  if (batchClaimableCount > 0) {
    claimBadgeText = t("claim.badge.claimable", { count: batchClaimableCount });
  } else if (manualClaimCount > 0) {
    claimBadgeText = t("claim.badge.manual", { count: manualClaimCount });
  } else if (unclaimedAuthMissingCount > 0) {
    claimBadgeText = t("claim.badge.authMissing", { count: unclaimedAuthMissingCount });
  } else if (unclaimedSnapshotMissingCount > 0) {
    claimBadgeText = t("claim.badge.snapshotMissing", { count: unclaimedSnapshotMissingCount });
  } else if (claimBlockedCount > 0) {
    claimBadgeText = t("claim.badge.blocked", { count: claimBlockedCount });
  } else if (unknownClaimCount > 0) {
    claimBadgeText = t("claim.badge.unknown", { count: unknownClaimCount });
  } else if (claimedCount > 0) {
    claimBadgeText = t("claim.badge.allClaimed");
  }

  const runningClientsCount = targetToolIds.filter(
    (tid) => Boolean(clientStatuses[tid]?.isRunning)
  ).length;

  return {
    total: scopeAccounts.length,
    healthyCount,
    attentionCount,
    disabledCount,
    eligibleClaimTotal,
    claimableCount,
    claimedCount,
    unsupportedClaimCount,
    unclaimedAuthMissingCount,
    unclaimedSnapshotMissingCount,
    claimBlockedCount,
    manualClaimCount,
    batchClaimableCount,
    unknownClaimCount,
    allClaimed,
    claimActionState,
    claimBadgeText,
    activeClientsCount,
    scopeToolCapacity: targetToolIds.length,
    runningClientsCount,
    filterCounts: {
      all: scopeAccounts.length,
      active_client: activeClientsCount,
      claimable: claimableCount,
      attention: attentionCount,
    },
  };
}

/**
 * 平铺视图的排序优先级。
 *
 * 数值越小越靠前。顺序体现「额度管理器」的核心意图：**先处理需要我动手的**。
 */
export const FLAT_SORT_TIER = {
  /** 过期 / 风控暂停 / 未完成授权 —— 不处理就无法使用 */
  attention: 0,
  /** 今日可领取 —— 该去点一下 */
  claimable: 1,
  /** 本机客户端当前挂载 —— 正在使用中 */
  activeOnClient: 2,
  /** 其余正常账号 */
  normal: 3,
} as const;

/**
 * 平铺视图排序：语义优先，工具顺序与分组视图保持一致。
 *
 * 背景：平铺视图此前**不做任何排序**，直接继承后端
 * `ORDER BY tool_id ASC, is_active_on_client DESC, created_at ASC`
 * 的顺序。这带来两个实际问题：
 *
 * 1. 工具顺序是 `tool_id` 字典序（minimax → qoder → trae → workbuddy），
 *    与分组视图的插件 `order`（内置 manifest 声明顺序）恰好相反。用户在两个视图
 *    间切换时所有卡片位置全变，观感混乱。
 * 2. `is_active_on_client` 的优先级在 `tool_id` 之后，导致「当前挂载的账号」
 *    会被字典序更靠前的工具挤到后面 —— 用户最该第一眼看到的信息被淹没。
 *
 * 本函数用**已存在的字段**（status / claimStatus / isActiveOnClient / toolId /
 * label）重新排序，不依赖后端改动，也不扩展 DTO：
 *
 * - 分层：待处理 → 可领取 → 挂载中 → 其余
 * - 层内：按插件 `order` 排工具，与分组视图一致
 * - 工具内：保持传入顺序（后端已按 created_at 稳定排序，等于「先导入的在前」）
 *
 * 排序是**稳定**的：同层同工具内不重排，避免每次刷新卡片跳动。
 */
/**
 * `isAccountClaimable` 的适配器直传版本（内部使用，避免重复线性查找）。
 */
function isAccountClaimableWithAdapter(
  acc: AccountSummary,
  adapter: AdapterManifest | undefined
): boolean {
  const supportsClaim = adapter ? adapter.capabilities.supportsDailyClaim : false;
  const claimRequiresSwitch =
    adapter?.capabilities.claimRequiresClientSwitch ?? false;
  return (
    supportsClaim &&
    acc.status === "active" &&
    acc.hasApiToken !== false &&
    !(claimRequiresSwitch && acc.hasLocalSnapshot === false) &&
    !isManualClaimBlockedByMissingSnapshot(acc) &&
    !acc.claimBlockReason &&
    getEffectiveClaimStatus(acc) === "available"
  );
}

export function sortAccountsForFlatView(
  accounts: AccountSummary[],
  adapters: AdapterManifest[]
): AccountSummary[] {
  const toolOrder = new Map<string, number>();
  getVisibleTools(adapters).forEach((tool, index) => {
    toolOrder.set(tool.id, index);
  });

  // 预建 toolId → adapter 索引：isAccountClaimable 内部会按 toolId 查找适配器，
  // 若直接传入 adapters 数组，每个账号都要线性扫描一次。账号量虽小，但排序
  // 在每次过滤/刷新时都会执行，索引化后开销从 O(n·m) 降为 O(n)。
  const adapterById = new Map(adapters.map((a) => [a.id, a]));
  const claimableCache = new Map<string, boolean>();

  const tierOf = (acc: AccountSummary): number => {
    // 已停用是用户主动关闭的，不需要提醒处理，归入 normal
    if (acc.status !== "disabled" && isAccountNeedingAttention(acc, adapters)) {
      return FLAT_SORT_TIER.attention;
    }
    // 同一账号的 claimable 判定在本次排序内只算一次
    let claimable = claimableCache.get(acc.id);
    if (claimable === undefined) {
      const adapter = adapterById.get(acc.toolId);
      claimable = isAccountClaimableWithAdapter(acc, adapter);
      claimableCache.set(acc.id, claimable);
    }
    if (claimable) {
      return FLAT_SORT_TIER.claimable;
    }
    if (acc.isActiveOnClient) {
      return FLAT_SORT_TIER.activeOnClient;
    }
    return FLAT_SORT_TIER.normal;
  };

  // 先记录原始下标，作为同层同工具内的稳定兜底
  const decorated = accounts.map((acc, index) => ({
    acc,
    index,
    tier: tierOf(acc),
    toolRank: toolOrder.get(acc.toolId) ?? Number.MAX_SAFE_INTEGER,
  }));

  decorated.sort((a, b) => {
    if (a.tier !== b.tier) return a.tier - b.tier;
    if (a.toolRank !== b.toolRank) return a.toolRank - b.toolRank;
    return a.index - b.index;
  });

  return decorated.map((d) => d.acc);
}
