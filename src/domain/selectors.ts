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

const CLAIM_CACHE_GRACE_MS = 120_000;

/**
 * 每日重置型工具：与后端 `storage::is_daily_reset_tool` 同口径，
 * 由 `src/data/__fixtures__/claimRules.golden.json` 跨端 golden 锁定。
 */
export const DAILY_RESET_TOOLS: readonly ToolId[] = [
  "trae_cn",
  "trae",
  "workbuddy",
  "workbuddy_ai",
  "minimax_code_cn",
  "lobsterai",
  "doubaowork",
  "codearts",
];
const DAILY_RESET_TOOL_SET = new Set<string>(DAILY_RESET_TOOLS);

/** 缺本机快照时无需补快照的工具（无本机切号能力，见 `isAccountMissingLocalSnapshot`）。 */
export const MISSING_SNAPSHOT_EXEMPT_TOOLS: readonly ToolId[] = ["codearts"];

function isFreshPostClaimSnapshot(
  fetchedAt?: string,
  lastClaimedAt?: string
): boolean {
  if (!fetchedAt || !lastClaimedAt) return false;
  const fetchedMs = Date.parse(fetchedAt);
  const claimedMs = Date.parse(lastClaimedAt);
  if (Number.isNaN(fetchedMs) || Number.isNaN(claimedMs)) return false;
  return fetchedMs - claimedMs > CLAIM_CACHE_GRACE_MS;
}

export function getEffectiveClaimStatus(acc: AccountSummary): ClaimStatus {
  const raw = acc.latestQuota?.claimStatus;
  if (raw === "unsupported") return "unsupported";

  // 与后端 normalize_daily_claim_status 同口径：每日重置型工具在刚领完的短宽限窗内
  // 以 lastClaimedAt 兜底屏蔽服务端缓存延迟；超过宽限窗后若服务端仍明确返回 available，
  // 以服务端真实状态为准；Qoder 活动按周期，不做自然日覆盖。
  const dailyResetTool = DAILY_RESET_TOOL_SET.has(acc.toolId);
  if (dailyResetTool && acc.lastClaimedAt && isSameCstDay(acc.lastClaimedAt)) {
    if (
      raw === "available" &&
      acc.latestQuota &&
      isSameCstDay(acc.latestQuota.fetchedAt) &&
      isFreshPostClaimSnapshot(acc.latestQuota.fetchedAt, acc.lastClaimedAt)
    ) {
      return "available";
    }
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
  return !MISSING_SNAPSHOT_EXEMPT_TOOLS.includes(acc.toolId);
}

export function isAccountClaimBlockedByMissingSnapshot(
  acc: AccountSummary,
  adapters?: AdapterManifest[]
): boolean {
  if (acc.hasLocalSnapshot !== false) return false;
  // 已经在桌面端登录的账号不需要切号：快照缺失不影响本次领取。
  // 与后端 scheduler 的守卫（!already_active && !has_local_snapshot）同口径，
  // 否则会把「当前就在登、本来能直接领」的账号误判为「需先补快照」。
  if (acc.isActiveOnClient) return false;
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
    // 注意：领取相关的正常业务状态（今日已领 / 未投放 / 待核实）都不算「待完善」，
    // 归入这里会让健康账号出现在待完善 KPI 里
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

/** 领取就绪状态的单一判定口径（卡片 / 托盘 / 批量 / 统计共用）。 */
export type ClaimReadinessState =
  /** 可直接领取（进入批量或卡片点击都会真的发请求） */
  | "claimable"
  /** 今日已领 */
  | "claimed"
  /** 账号无签到活动投放（终态） */
  | "unsupported"
  /** 服务端状态待核实（先查后领） */
  | "unknown"
  /** 只能从卡片手动领取（豆包两级流程） */
  | "manual"
  /** 缺在线授权 */
  | "need_auth"
  /** 缺本机切号快照，无法切换领取 */
  | "need_snapshot"
  /** 不满足前置条件（停用 / 适配器不支持 / 未加载） */
  | "ineligible";

export interface ClaimReadiness {
  state: ClaimReadinessState;
  /** 结构性可进入批量队列（与「今天是否已领」无关：显式 targetIds 允许已领账号入列） */
  batchEligible: boolean;
}

/**
 * 判定一个账号的领取就绪状态。
 *
 * **这是全仓唯一的口径**：卡片按钮禁用、托盘 inline 领取、批量候选、仪表盘统计
 * 都必须走这里。此前四处各算一遍，「缺快照」「手动领取」「待核实」三种状态
 * 反复出现口径分叉（改了一处、另一处还在按旧规则）。
 */
export function getClaimReadiness(
  acc: AccountSummary,
  adapters?: AdapterManifest[]
): ClaimReadiness {
  const adapter = adapters?.find((a) => a.id === acc.toolId);
  const supportsClaim = adapter ? adapter.capabilities.supportsDailyClaim : false;
  const manualOnly = isManualClaimOnlyTool(acc.toolId);
  const ineligible: ClaimReadiness = { state: "ineligible", batchEligible: false };

  if (!supportsClaim) return ineligible;
  if (acc.status !== "active") return ineligible;
  if (acc.hasApiToken === false) {
    return { state: "need_auth", batchEligible: false };
  }

  // 复用既有判定，避免"冷切型缺快照"与"手动型缺快照"两套规则再次各写一遍
  const snapshotMissing =
    isAccountClaimBlockedByMissingSnapshot(acc, adapters) ||
    isManualClaimBlockedByMissingSnapshot(acc);
  if (snapshotMissing) {
    return { state: "need_snapshot", batchEligible: false };
  }

  // 结构性可入列：与今日是否已领无关（显式 targetIds 会把已领账号一起交给后端幂等跳过）
  const batchEligible = !manualOnly;

  switch (getEffectiveClaimStatus(acc)) {
    case "unsupported":
      return { state: "unsupported", batchEligible: false };
    case "claimed":
      // 结构性可入列：显式 targetIds 时后端会按幂等自行跳过
      return { state: "claimed", batchEligible };
    case "available":
      return manualOnly
        ? { state: "manual", batchEligible: false }
        : { state: "claimable", batchEligible };
    default:
      return { state: "unknown", batchEligible };
  }
}

export function isAccountClaimable(
  acc: AccountSummary,
  adapters: AdapterManifest[]
): boolean {
  const { state } = getClaimReadiness(acc, adapters);
  // 「手动领取」也算可领：它只是不走批量，卡片上仍然能领
  return state === "claimable" || state === "manual";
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
export const MANUAL_CLAIM_ONLY_TOOLS: readonly ToolId[] = ["doubaowork"];
const MANUAL_CLAIM_ONLY_TOOL_SET = new Set<string>(MANUAL_CLAIM_ONLY_TOOLS);

export function isManualClaimOnlyTool(toolId: ToolId): boolean {
  return MANUAL_CLAIM_ONLY_TOOL_SET.has(toolId);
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
      const readiness = getClaimReadiness(acc, adapters);
      return readiness.batchEligible && readiness.state === "claimable";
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
    // 口径统一走 getClaimReadiness：手动领取型工具、缺快照、缺授权、停用、
    // 历史阻断标记都在那里判定，不在这里再写一遍。
    const readiness = getClaimReadiness(acc, adapters);
    if (!readiness.batchEligible) return false;
    if (opts.targetIds) return true;
    return (
      readiness.state === "claimable" ||
      (opts.includeUnknown === true && readiness.state === "unknown")
    );
  });
}

export function selectManualUnknownClaimIds(
  accounts: AccountSummary[],
  adapters: AdapterManifest[],
  opts: { targetIds?: string[]; toolId?: ToolId } = {}
): string[] {
  return accounts
    .filter((acc) => {
      if (opts.targetIds && !opts.targetIds.includes(acc.id)) return false;
      if (!opts.targetIds && opts.toolId && acc.toolId !== opts.toolId) return false;
      const readiness = getClaimReadiness(acc, adapters);
      return !readiness.batchEligible && readiness.state === "unknown";
    })
    .map((acc) => acc.id);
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
  /** 只能手动领取（卡片上点领取）的账号数。 */
  manualClaimCount: number;
  /** 「一键领取」真正能覆盖的账号数（= claimableCount - manualClaimCount）。 */
  batchClaimableCount: number;
  unknownClaimCount: number;
  /** 可进入「核实并领取」批量队列的待核实账号数（排除豆包等仅手动领取型）。 */
  batchUnknownClaimCount: number;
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
  let manualClaimCount = 0;
  let unknownClaimCount = 0;
  let batchUnknownClaimCount = 0;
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

    // 分桶口径与卡片/托盘/批量完全一致（都走 getClaimReadiness），
    // 避免「统计说待领、按钮却是禁用的」这类分叉。
    const readiness = getClaimReadiness(acc, adapters);
    switch (readiness.state) {
      case "ineligible":
        break;
      case "need_auth":
        unclaimedAuthMissingCount += 1;
        break;
      case "need_snapshot":
        unclaimedSnapshotMissingCount += 1;
        break;
      case "unsupported":
        unsupportedClaimCount += 1;
        break;
      case "claimed":
        eligibleClaimTotal += 1;
        claimedCount += 1;
        break;
      case "claimable":
        eligibleClaimTotal += 1;
        claimableCount += 1;
        break;
      case "manual":
        // 手动领取型工具（豆包）计入「待领」，但不进「一键领取」队列
        eligibleClaimTotal += 1;
        claimableCount += 1;
        manualClaimCount += 1;
        break;
      case "unknown":
        eligibleClaimTotal += 1;
        unknownClaimCount += 1;
        if (readiness.batchEligible) {
          batchUnknownClaimCount += 1;
        }
        break;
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
    manualClaimCount,
    batchClaimableCount,
    unknownClaimCount,
    batchUnknownClaimCount,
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
    !(claimRequiresSwitch && acc.hasLocalSnapshot === false && !acc.isActiveOnClient) &&
    !isManualClaimBlockedByMissingSnapshot(acc) &&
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
