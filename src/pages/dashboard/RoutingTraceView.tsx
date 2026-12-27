import { useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  ArrowRight,
  Bot,
  Check,
  ChevronDown,
  ChevronUp,
  Copy,
  Layers,
  Play,
  RefreshCw,
  Search,
  SearchX,
  ShieldCheck,
  Sparkles,
  X,
  Zap,
} from "lucide-react";
import { SelectMenu } from "../../components/ui/SelectMenu";
import { SegmentedControl } from "../../components/ui/SegmentedControl";
import { Tooltip } from "../../components/ui/Tooltip";
import { prefersReducedMotion } from "../../components/ui/gsap";
import { useGSAP, gsap } from "../../components/ui/gsap";
import {
  usePoolActions,
  usePoolBindings,
  usePoolCandidates,
  usePoolPools,
  usePoolTraces,
  usePoolWorkspaceStatus,
} from "../../context/usePoolPrototypeStore";
import { useOptionalQwitch } from "../../context/QwitchContext";
import {
  MEMBER_TIER_META,
  WIRE_PROTOCOL_META,
  resolveMemberTierShortLabel,
  splitScopedModelId,
} from "../../domain/poolDomain";
import { localizeRoutingText } from "../../domain/routingText";
import { localizeBackendError } from "../../i18n/backendErrors";
import { formatModelIdForDisplay, getToolBrandMeta, getToolDisplayOrder } from "../../domain/toolRegistry";
import type { RoutingTraceItem, TargetAgentId } from "../../types/pool";
import { AgentBrandIcon, UpstreamMemberIcon } from "../../components/AgentBrandIcon";
import { GatewayUsagePanel } from "../../components/usage/GatewayUsagePanel";
import { t as translate, useI18n } from "../../i18n";

/** 路由观测页的状态筛选口径：全部 / 直接命中 / Failover 接管 / 失败。 */
type RoutingStatusFilter = "all" | "failover_success" | "failed" | "success";

function traceMatchesTool(trace: RoutingTraceItem, toolId: string): boolean {
  if (trace.finalToolId === toolId) return true;
  if (splitScopedModelId(trace.requestedModel).toolId === toolId) return true;
  return trace.attempts.some((a) => a.toolId === toolId);
}

function renderStatusBadge(trace: RoutingTraceItem) {
  if (trace.status === "failover_success") {
    return (
      <span className="badge whitespace-nowrap badge-warn">
        {translate("routing.badgeFailover")}
      </span>
    );
  }
  if (trace.status === "failed") {
    return (
      <span className="badge whitespace-nowrap badge-danger">
        {trace.attempts.length > 0
          ? translate("routing.badgeFailed")
          : translate("routing.badgeNoMember")}
      </span>
    );
  }
  return (
    <span className="badge whitespace-nowrap badge-success">
      {translate("routing.badgeDirect")}
    </span>
  );
}

/**
 * 链路条：客户端 → 本地网关（协议桥接）→ 命中的上游账号。
 *
 * 「错位互锁」形态语言在全站的落点：三个节点统一用 .qwt-node
 * （深色圆核 + 翡翠 45° 楔形），楔形朝向右下——正好指向下一个节点。
 * 这与 Qwitch 图腾的「错位尖角半体」同源，而这里恰恰是「互锁」
 * 这个词在产品里唯一成立的现场（客户端 / 网关 / 上游三方咬合）。
 *
 * 失败路径用语义色表达：断链变玫红，末端节点加玫红描边 + 红点，
 * 形态语言保持统一，失败只改颜色不改形状。
 */
function TraceChain({
  trace,
  agentName,
}: {
  trace: RoutingTraceItem;
  agentName: string;
}) {
  const failed = trace.status === "failed";
  const failover = trace.status === "failover_success";
  const incoming = WIRE_PROTOCOL_META[trace.incomingProtocol]?.label ?? trace.incomingProtocol;
  const strokeClass = failed
    ? "stroke-rose-400/85"
    : failover
      ? "qw-topo-flow stroke-amber-500/80 dark:stroke-amber-400/80"
      : "qw-topo-flow stroke-brand-500/80 dark:stroke-brand-400/80";
  const arrowClass = failed
    ? "text-rose-400"
    : failover
      ? "text-amber-500"
      : "text-brand-500/80 dark:text-brand-400/80";

  return (
    <div className="flex items-start gap-1.5">
      <span className="flex min-w-0 flex-1 flex-col items-center gap-1">
        <span className="qwt-node h-7 w-7 shrink-0" title={agentName}>
          <AgentBrandIcon agentId={trace.agentId} size="xs" />
        </span>
        <span className="w-full max-w-[7rem] truncate text-center text-label-xs font-medium text-zinc-700 dark:text-zinc-200">
          {agentName}
        </span>
      </span>

      <span aria-hidden="true" className="flex min-w-4 flex-1 items-center pt-2.5">
        <svg className="h-2.5 flex-1" viewBox="0 0 48 10" preserveAspectRatio="none">
          <line
            x1="0"
            y1="5"
            x2="48"
            y2="5"
            strokeWidth="1.5"
            strokeDasharray="4 4"
            className={strokeClass}
          />
        </svg>
        <ArrowRight className={`-ml-0.5 h-3 w-3 shrink-0 ${arrowClass}`} />
      </span>

      <span className="flex min-w-0 flex-1 flex-col items-center gap-1">
        <span
          className="qwt-node h-7 w-7 shrink-0"
          data-tone={failed ? "danger" : failover ? "warn" : "brand"}
          title={incoming}
        >
          <ShieldCheck className="h-3.5 w-3.5" aria-hidden="true" />
        </span>
        <span className="w-full max-w-[7rem] truncate text-center text-label-xs font-medium text-zinc-700 dark:text-zinc-200">
          {incoming}
        </span>
      </span>

      <span aria-hidden="true" className="flex min-w-4 flex-1 items-center pt-2.5">
        <svg className="h-2.5 flex-1" viewBox="0 0 48 10" preserveAspectRatio="none">
          <line
            x1="0"
            y1="5"
            x2="48"
            y2="5"
            strokeWidth="1.5"
            strokeDasharray="4 4"
            className={strokeClass}
          />
        </svg>
        <ArrowRight className={`-ml-0.5 h-3 w-3 shrink-0 ${arrowClass}`} />
      </span>

      <span className="flex min-w-0 flex-1 flex-col items-center gap-1">
        <span
          className={`qwt-node h-7 w-7 shrink-0 ${failed ? "ring-2 ring-rose-500/60" : ""}`}
          data-tone={failed ? "danger" : undefined}
          title={localizeRoutingText(trace.finalAccountLabel)}
        >
          <UpstreamMemberIcon toolId={trace.finalToolId} size="xs" />
        </span>
        <span className="flex w-full max-w-[7rem] items-center justify-center gap-1">
          {failed && (
            <span aria-hidden="true" className="dot-danger h-1.5 w-1.5 shrink-0 rounded-full" />
          )}
          <span className="min-w-0 truncate text-label-xs font-medium text-zinc-700 dark:text-zinc-200">
            {localizeRoutingText(trace.finalAccountLabel)}
          </span>
        </span>
      </span>
    </div>
  );
}

function TraceInspectorContent({
  trace,
  agentName,
}: {
  trace: RoutingTraceItem;
  agentName: string;
}) {
  const { t, formatNumber } = useI18n();
  const isLegacyUnsplit =
    (trace.inputTokens ?? 0) === 0 &&
    (trace.outputTokens ?? 0) === 0 &&
    (trace.cacheReadTokens ?? 0) === 0 &&
    (trace.totalTokens ?? 0) > 0;
  return (
    <div className="space-y-3">
      <div className="rounded-card bg-zinc-900/[0.03] px-3 py-2.5 text-meta dark:bg-white/[0.035]">
        {/* 链路条置顶：先看清「谁请求、经由哪个协议桥、落到哪个账号」，再看细节 */}
        <TraceChain trace={trace} agentName={agentName} />
        <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2 border-t border-zinc-900/[0.06] pt-2.5 dark:border-white/[0.07]">
          <div className="flex flex-wrap items-center gap-1.5 text-zinc-500 dark:text-zinc-400">
            <span>{t("routing.protocolBridge")}</span>
            <span className="font-medium text-zinc-800 dark:text-zinc-200">
              {WIRE_PROTOCOL_META[trace.incomingProtocol]?.label ?? trace.incomingProtocol}
            </span>
            <ArrowRight className="h-3 w-3 shrink-0" aria-hidden="true" />
            <span className="font-medium text-zinc-800 dark:text-zinc-200">
              {WIRE_PROTOCOL_META[trace.upstreamProtocol]?.label ?? trace.upstreamProtocol}
            </span>
          </div>
          {trace.cacheAffinityHit && (
            <span className="text-label-xs font-medium text-sky-700 dark:text-sky-300">
              {t("routing.cacheAffinityHit")}
            </span>
          )}
        </div>
        <div className="mt-1.5 break-all font-mono text-label-xs text-zinc-500 dark:text-zinc-400">
          {t("routing.lockedRequest")}<span className="text-zinc-900 dark:text-zinc-100">{trace.requestedModel}</span>
          <span className="mx-1.5 text-zinc-400">→</span>
          {t("routing.finalModel")}<span className="text-zinc-900 dark:text-zinc-100">{trace.finalModel}</span>
        </div>
        <div className="mt-1.5 flex flex-wrap items-center justify-between gap-2 font-mono text-label-xs text-zinc-500 dark:text-zinc-400">
          <span>
            {isLegacyUnsplit
              ? t("usage.traceTokensLegacy", {
                  total: formatNumber(trace.totalTokens ?? 0),
                  ttft: trace.ttftMs,
                })
              : t("usage.traceTokensDetail", {
                  input: trace.inputTokens ?? 0,
                  cacheRead: trace.cacheReadTokens ?? 0,
                  cacheWrite: trace.cacheWriteTokens ?? 0,
                  output: trace.outputTokens ?? 0,
                  reasoning: trace.reasoningTokens ?? 0,
                  duration: trace.durationMs ?? trace.ttftMs,
                })}
          </span>
          <span className="badge badge-neutral">
            {trace.usageSource === "measured"
              ? t("usage.sourceMeasured")
              : trace.usageSource === "estimated"
                ? t("usage.sourceEstimated")
                : t("usage.sourceUnmeasured")}
          </span>
        </div>
      </div>

      <div className="space-y-2">
        <div className="text-meta font-semibold text-zinc-500 dark:text-zinc-400">
          {t("routing.timeline", { count: trace.attempts.length })}
        </div>
        <div className="space-y-0">
          {trace.attempts.map((att, idx) => {
            const isLast = idx === trace.attempts.length - 1;
            const stepToneClass =
              att.outcome === "ok"
                ? "border-emerald-500/40 tone-success dark:border-emerald-400/40"
                : att.outcome === "401_refreshed" || att.outcome === "follow_up"
                  ? "border-sky-500/40 tone-info"
                  : att.outcome === "auth_expired" || att.outcome === "http_error"
                    ? "border-rose-500/40 tone-danger"
                    : "border-amber-500/40 tone-warn";
            return (
              <div
                key={`${att.accountLabel}-${att.model}-${idx}`}
                className="flex items-stretch gap-2.5"
              >
                <div className="flex w-5 shrink-0 flex-col items-center">
                  <span
                    className={`mt-2 flex h-5 w-5 shrink-0 items-center justify-center rounded-full border font-mono text-label-xs font-semibold ${stepToneClass}`}
                  >
                    {idx + 1}
                  </span>
                  {!isLast && (
                    <span
                      aria-hidden="true"
                      className="my-1 w-px flex-1 bg-zinc-200 dark:bg-zinc-700/80"
                    />
                  )}
                </div>
                <div
                  className={`flex min-w-0 flex-1 items-start gap-2 rounded-card px-2.5 py-2 ${
                    // 卡片底色必须与步骤徽标的语义色一致：
                    // 此前凭据失效 / 上游错误用玫红徽标却配琥珀底，
                    // 同一屏里出现两套「失败色」。
                    att.outcome === "ok"
                      ? "bg-emerald-500/[0.045] dark:bg-emerald-500/[0.06]"
                      : att.outcome === "401_refreshed" || att.outcome === "follow_up"
                        ? "bg-sky-500/[0.045] dark:bg-sky-500/[0.06]"
                        : att.outcome === "auth_expired" || att.outcome === "http_error"
                          ? "bg-rose-500/[0.05] dark:bg-rose-500/[0.07]"
                          : att.outcome === "429_cooldown" || att.outcome === "skipped_incompatible"
                            ? "bg-amber-500/[0.045] dark:bg-amber-500/[0.06]"
                            : "bg-zinc-900/[0.025] dark:bg-white/[0.025]"
                  } ${isLast ? "" : "mb-2"}`}
                >
                  <UpstreamMemberIcon toolId={att.toolId} size="xs" className="mt-0.5 shrink-0" />
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-1 text-meta">
                      <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                        <span className="truncate font-semibold text-zinc-900 dark:text-zinc-100">
                          {localizeRoutingText(att.accountLabel)}
                        </span>
                        {att.tier && (
                          <span
                            className={`badge whitespace-nowrap ${MEMBER_TIER_META[att.tier]?.badgeClass ?? "badge-neutral"}`}
                          >
                            {resolveMemberTierShortLabel(att.tier, t)}
                          </span>
                        )}
                        <code className="break-all font-mono text-label-xs text-zinc-500">
                          {att.model}
                        </code>
                      </div>

                      <div className="flex shrink-0 items-center gap-1.5">
                        <span
                          className={`badge whitespace-nowrap ${
                            att.outcome === "ok"
                              ? "badge-success"
                              : att.outcome === "401_refreshed" || att.outcome === "follow_up"
                                ? "badge-info"
                                : att.outcome === "auth_expired"
                                  ? "badge-danger"
                                  : att.outcome === "http_error"
                                    ? "badge-danger"
                                    : att.outcome === "skipped_incompatible"
                                      ? "border-orange-500/30 bg-orange-500/12 text-orange-800 dark:text-orange-300"
                                      : "badge-warn"
                          }`}
                        >
                          {att.outcome === "ok"
                            ? t("routing.outcome.ok")
                            : att.outcome === "429_cooldown"
                              ? t("routing.outcome.429")
                              : att.outcome === "401_refreshed"
                                ? t("routing.outcome.401")
                                : att.outcome === "auth_expired"
                                  ? t("routing.outcome.expired")
                                  : att.outcome === "http_error"
                                    ? t("routing.outcome.httpError")
                                    : att.outcome === "follow_up"
                                      ? t("routing.outcome.followUp")
                                      : att.outcome === "skipped_incompatible"
                                        ? t("routing.outcome.incompatible")
                                        : t("routing.outcome.activeSkip")}
                        </span>
                        <span className="font-mono text-label-xs tabular-nums text-zinc-500 dark:text-zinc-400">
                          {att.latencyMs == null ? "—" : `${att.latencyMs}ms`}
                        </span>
                      </div>
                    </div>
                    <p className="mt-0.5 break-words text-label-xs text-zinc-600 dark:text-zinc-400">
                      {localizeRoutingText(att.detail)}
                    </p>
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}

export function RoutingTraceView({
  onOpenSimulation,
}: {
  onOpenSimulation: (poolId?: string) => void;
}) {
  const { t, formatNumber } = useI18n();
  const { traces } = usePoolTraces();
  const { pools } = usePoolPools();
  const { candidates } = usePoolCandidates();
  const { agentBindings } = usePoolBindings();
  const { isWorkspaceReady } = usePoolWorkspaceStatus();
  const { refreshWorkspace } = usePoolActions();
  const [subView, setSubView] = useState<"usage" | "traces">("usage");
  const [agentFilter, setAgentFilter] = useState<"all" | TargetAgentId>("all");
  const [toolFilter, setToolFilter] = useState<"all" | string>("all");
  const [statusFilter, setStatusFilter] = useState<RoutingStatusFilter>("all");
  const [search, setSearch] = useState("");
  const userToggledRef = useRef(false);
  const filterKey = `${agentFilter}|${toolFilter}|${statusFilter}|${search}`;
  const prevFilterKeyRef = useRef(filterKey);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const subViewRef = useRef<HTMLDivElement | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(traces[0]?.id ?? null);
  const [refreshing, setRefreshing] = useState(false);
  /** 顶部刷新按钮同时驱动用量面板重新取数：同屏只保留一个刷新入口。 */
  const [usageRefreshToken, setUsageRefreshToken] = useState(0);
  const [copiedTraceId, setCopiedTraceId] = useState<string | null>(null);
  const copyTimerRef = useRef<number | null>(null);
  const seenTraceIdsRef = useRef<Set<string> | null>(null);
  const [arrivedIds, setArrivedIds] = useState<ReadonlySet<string>>(() => new Set());
  const arriveTimerRef = useRef<number | null>(null);

  /**
   * 子视图切换的过渡。
   *
   * 此前两个子视图是「硬切」：内容瞬间替换，眼睛要重新定位。
   * 这里给切换后的容器加一次极短的淡入 + 4px 上移，
   * 让「换了一块内容」这件事被看见，但幅度小到不构成干扰。
   */
  useGSAP(
    () => {
      const el = subViewRef.current;
      if (!el || prefersReducedMotion()) return;
      gsap.fromTo(
        el,
        { opacity: 0, y: 4 },
        {
          opacity: 1,
          y: 0,
          duration: 0.24,
          ease: "power3.out",
          clearProps: "transform,opacity",
        }
      );
    },
    { dependencies: [subView], scope: rootRef }
  );

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      if (arriveTimerRef.current !== null) {
        window.clearTimeout(arriveTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    if (traces.length === 0) return;
    const seen = seenTraceIdsRef.current;
    if (seen === null) {
      seenTraceIdsRef.current = new Set(traces.map((t) => t.id));
      return;
    }
    const newlyArrived: string[] = [];
    for (const trace of traces) {
      if (!seen.has(trace.id)) {
        newlyArrived.push(trace.id);
      }
      seen.add(trace.id);
    }
    // 长会话下已见集合会无限增长：超过阈值后按当前列表裁剪，仅保留仍可见的 ID。
    if (seen.size > 1000) {
      const currentIds = new Set(traces.map((t) => t.id));
      for (const id of Array.from(seen)) {
        if (!currentIds.has(id)) seen.delete(id);
      }
    }
    if (newlyArrived.length >= 1 && newlyArrived.length <= 3) {
      setArrivedIds(new Set(newlyArrived));
      if (arriveTimerRef.current !== null) {
        window.clearTimeout(arriveTimerRef.current);
      }
      arriveTimerRef.current = window.setTimeout(() => {
        arriveTimerRef.current = null;
        setArrivedIds(new Set());
      }, 950);
    }
  }, [traces]);

  const copyTraceSummary = (trace: RoutingTraceItem) => {
    const lines = [
      `[${trace.timestamp}] ${trace.agentId} · ${localizeBackendError(trace.poolName)} (${trace.status})`,
      `Protocol: ${WIRE_PROTOCOL_META[trace.incomingProtocol]?.label ?? trace.incomingProtocol} -> ${WIRE_PROTOCOL_META[trace.upstreamProtocol]?.label ?? trace.upstreamProtocol}`,
      `Model: ${trace.requestedModel} -> ${trace.finalModel}`,
      `Metrics: TTFT ${trace.ttftMs}ms, ${trace.totalTokens} tok (in=${trace.inputTokens ?? 0}, cacheRead=${trace.cacheReadTokens ?? 0}, cacheWrite=${trace.cacheWriteTokens ?? 0}, out=${trace.outputTokens ?? 0}, reasoning=${trace.reasoningTokens ?? 0}, dur=${trace.durationMs ?? trace.ttftMs}ms, src=${trace.usageSource ?? "unmeasured"}), cacheAffinity=${trace.cacheAffinityHit}`,
      `Attempts (${trace.attempts.length}):`,
      ...trace.attempts.map(
        (a, i) =>
          `  ${i + 1}. ${localizeRoutingText(a.accountLabel)} (${a.model}) -> ${a.outcome} (${a.latencyMs == null ? "—" : `${a.latencyMs}ms`}): ${localizeRoutingText(a.detail)}`
      ),
    ];
    const markCopied = () => {
      setCopiedTraceId(trace.id);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => {
        copyTimerRef.current = null;
        setCopiedTraceId((prev) => (prev === trace.id ? null : prev));
      }, 1500);
    };
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      // 只有真正写入成功才显示「已复制」；权限拒绝/非安全上下文不能假装成功。
      void navigator.clipboard.writeText(lines.join("\n")).then(markCopied).catch(() => {});
    }
  };

  useEffect(() => {
    void refreshWorkspace?.();
  }, [refreshWorkspace]);

  const stats = useMemo(() => {
    const total = traces.length;
    const failovers = traces.filter((t) => t.status === "failover_success").length;
    const failedCount = traces.filter((t) => t.status === "failed").length;
    const successCount = traces.filter((t) => t.status !== "failed").length;
    const directSuccessCount = traces.filter((t) => t.status === "success").length;
    const cacheHits = traces.filter((t) => t.cacheAffinityHit).length;
    const healthyUpstreams = candidates.filter((c) => c.accountStatus === "active").length;

    return {
      total,
      successRate: total > 0 ? Math.round((successCount / total) * 100) : 100,
      directSuccessCount,
      failovers,
      failedCount,
      cacheHitRate: total > 0 ? Math.round((cacheHits / total) * 100) : 0,
      healthyUpstreams,
      totalUpstreams: candidates.length,
    };
  }, [traces, candidates]);

  const qwitchCtx = useOptionalQwitch();
  const apiProviders = useMemo(
    () => qwitchCtx?.apiProviders ?? [],
    [qwitchCtx?.apiProviders]
  );
  const apiProviderNameMap = useMemo(
    () => new Map(apiProviders.map((p) => [p.id, p.name])),
    [apiProviders]
  );

  const toolFilterItems = useMemo(() => {
    const ordered: string[] = getToolDisplayOrder();
    const extras = new Set<string>();
    for (const c of candidates) {
      if (!ordered.includes(c.toolId)) extras.add(c.toolId);
    }
    for (const t of traces) {
      if (t.finalToolId && !ordered.includes(t.finalToolId)) extras.add(t.finalToolId);
      const scopedTid = splitScopedModelId(t.requestedModel).toolId;
      if (scopedTid && !ordered.includes(scopedTid)) extras.add(scopedTid);
    }
    const allIds = [...ordered, ...Array.from(extras)];
    return allIds
      .map((tid) => ({
        toolId: tid,
        label:
          apiProviderNameMap.get(tid) ??
          getToolBrandMeta(tid, qwitchCtx?.adapters).name,
        count: traces.filter((t) => traceMatchesTool(t, tid)).length,
      }))
      .filter(
        (item) =>
          item.count > 0 ||
          candidates.some((c) => c.toolId === item.toolId) ||
          toolFilter === item.toolId
      );
  }, [candidates, traces, toolFilter, apiProviderNameMap, qwitchCtx?.adapters]);

  const filteredTraces = useMemo(() => {
    const q = search.trim().toLowerCase();
    return traces.filter((t) => {
      if (agentFilter !== "all" && t.agentId !== agentFilter) return false;
      if (toolFilter !== "all" && !traceMatchesTool(t, toolFilter)) return false;
      if (statusFilter !== "all" && t.status !== statusFilter) return false;
      if (!q) return true;
      const toolName = (
        apiProviderNameMap.get(t.finalToolId) ??
        getToolBrandMeta(t.finalToolId, qwitchCtx?.adapters).name
      ).toLowerCase();
      return (
        localizeBackendError(t.poolName).toLowerCase().includes(q) ||
        localizeRoutingText(t.finalAccountLabel).toLowerCase().includes(q) ||
        t.finalModel.toLowerCase().includes(q) ||
        t.requestedModel.toLowerCase().includes(q) ||
        toolName.includes(q)
      );
    });
  }, [
    traces,
    agentFilter,
    toolFilter,
    statusFilter,
    search,
    apiProviderNameMap,
    qwitchCtx?.adapters,
  ]);

  // 移除长列表并发 stagger 合成层，避免与主视图切页同时触发导致 Windows WebView2 掉帧。

  useEffect(() => {
    // 筛选条件变化后恢复自动跟随：否则一次手动点击会让后续筛选永远不再自动选中，
    // 详情区回退到 filteredTraces[0]，但列表高亮仍停留在已不可见的 selectedId。
    if (prevFilterKeyRef.current !== filterKey) {
      prevFilterKeyRef.current = filterKey;
      userToggledRef.current = false;
    }
    if (filteredTraces.length === 0) {
      userToggledRef.current = false;
      if (selectedId !== null) setSelectedId(null);
      return;
    }
    const stillVisible = filteredTraces.some((t) => t.id === selectedId);
    if (!stillVisible && !userToggledRef.current) {
      setSelectedId(filteredTraces[0].id);
    }
  }, [filteredTraces, selectedId, filterKey]);

  const selectedTrace = useMemo(
    () => filteredTraces.find((t) => t.id === selectedId) ?? filteredTraces[0] ?? null,
    [filteredTraces, selectedId]
  );

  const agentById = useMemo(
    () => new Map(agentBindings.map((b) => [b.agentId, b])),
    [agentBindings]
  );

  const traceCountByAgent = useMemo(() => {
    const counts = new Map<string, number>();
    for (const t of traces) {
      counts.set(t.agentId, (counts.get(t.agentId) ?? 0) + 1);
    }
    return counts;
  }, [traces]);

  const hasActiveFilter =
    Boolean(search.trim()) ||
    agentFilter !== "all" ||
    toolFilter !== "all" ||
    statusFilter !== "all";

  return (
    <div
      ref={rootRef}
      data-view-root
      className="flex min-h-0 flex-1 flex-col bg-white dark:bg-[var(--surface-card)] @3xl:h-full @3xl:overflow-hidden"
    >
      {/* 1. 顶部固定遥测指标栏 */}
      <section className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-zinc-200/80 bg-zinc-50/80 px-3.5 py-2 dark:border-zinc-800 dark:bg-zinc-950/60">
        {subView === "traces" ? (
        <div className="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-1 text-meta">
          <div className="flex items-center gap-1.5">
            <Activity className="h-3.5 w-3.5 text-brand-600 dark:text-brand-400" aria-hidden="true" />
            <span className="font-semibold tabular-nums text-zinc-900 dark:text-zinc-100">
              {t("routing.sample", { count: stats.total })}
            </span>
            <span className="text-meta font-medium tabular-nums text-emerald-700 dark:text-emerald-300">
              · {t("routing.successRate", { rate: stats.successRate })}
            </span>
          </div>

          <div className="flex items-center gap-1 text-zinc-600 dark:text-zinc-400">
            <RefreshCw className="h-3 w-3 text-amber-500" aria-hidden="true" />
            <span>{t("routing.failoverLabel")}</span>
            <strong className="tabular-nums text-zinc-900 dark:text-zinc-100">
              {stats.failovers}
            </strong>
          </div>

          <div className="flex items-center gap-1 text-zinc-600 dark:text-zinc-400">
            <Sparkles className="h-3 w-3 text-sky-500" aria-hidden="true" />
            <span>{t("routing.affinityHitLabel")}</span>
            <strong className="tabular-nums text-zinc-900 dark:text-zinc-100">
              {stats.cacheHitRate}%
            </strong>
          </div>

          <div className="flex items-center gap-1 text-zinc-600 dark:text-zinc-400">
            <ShieldCheck className="h-3 w-3 text-emerald-500" aria-hidden="true" />
            <span>{t("routing.channelsReady")}</span>
            <strong className="tabular-nums text-zinc-900 dark:text-zinc-100">
              {stats.healthyUpstreams}/{stats.totalUpstreams}
            </strong>
            <span className="hidden text-label-xs text-zinc-400 @lg:inline">
              {t("routing.poolCount", { count: pools.length })}
            </span>
          </div>
        </div>
        ) : (
          /* 用量子视图的顶部条此前是空的 <div />：
             右边只剩一枚孤零零的分段控件，视觉重心严重偏右。
             这里改放「网关侧」的基础遥测——它与用量面板互不重叠
             （面板讲 Token 消耗，这里讲网关拓扑），两态都有信息。 */
          <div className="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-1 text-meta">
            <div className="flex items-center gap-1.5">
              <ShieldCheck className="h-3.5 w-3.5 text-brand-600 dark:text-brand-400" aria-hidden="true" />
              <span className="text-zinc-600 dark:text-zinc-400">
                {t("routing.channelsReady")}
              </span>
              <strong className="tabular-nums text-zinc-900 dark:text-zinc-100">
                {stats.healthyUpstreams}/{stats.totalUpstreams}
              </strong>
            </div>

            <div className="flex items-center gap-1 text-zinc-600 dark:text-zinc-400">
              <Layers className="h-3 w-3 text-brand-500" aria-hidden="true" />
              <span>{t("routing.poolCount", { count: pools.length })}</span>
            </div>

            <div className="flex items-center gap-1 text-zinc-600 dark:text-zinc-400">
              <Bot className="h-3 w-3 text-brand-500" aria-hidden="true" />
              <span>
                {t("routing.boundAgents", {
                  count: agentBindings.filter((b) => b.mountedPoolIds.length > 0).length,
                })}
              </span>
            </div>
          </div>
        )}

        <div className="flex shrink-0 items-center gap-1.5">
          <SegmentedControl
            ariaLabel={t("usage.ariaSubView")}
            value={subView}
            onChange={(v) => setSubView(v as "usage" | "traces")}
            options={[
              { value: "usage", label: t("usage.tabOverview") },
              { value: "traces", label: t("usage.tabTraces") },
            ]}
          />
          <button
            type="button"
            disabled={refreshing}
            onClick={() => {
              setRefreshing(true);
              setUsageRefreshToken((n) => n + 1);
              void Promise.resolve(refreshWorkspace?.()).finally(() => setRefreshing(false));
            }}
            className="group btn btn-xs btn-secondary gap-1 whitespace-nowrap"
            title={t("common.refresh")}
          >
            <RefreshCw
              className={`h-3 w-3 transition-transform duration-200 ${
                refreshing ? "animate-spin" : "group-hover:rotate-[24deg]"
              }`}
              aria-hidden="true"
            />
            {refreshing ? t("routing.refreshing") : t("common.refresh")}
          </button>
        </div>
      </section>

      {subView === "usage" ? (
        <div
          ref={subViewRef}
          className="min-h-0 flex-1 overflow-x-hidden px-4 py-3.5 @3xl:overflow-y-auto"
        >
          <GatewayUsagePanel
            pools={pools}
            isTauriRuntime={Boolean(qwitchCtx?.isTauriRuntime)}
            refreshToken={usageRefreshToken}
          />
        </div>
      ) : (
        <>
      {/* 2. 单行紧凑筛选栏 */}
      <section className="flex shrink-0 flex-wrap items-center gap-2 border-b border-zinc-200/80 bg-white px-3.5 py-2 dark:border-zinc-800 dark:bg-zinc-900">
        <div className="relative min-w-[160px] flex-1">
          <Search
            className="pointer-events-none absolute top-1/2 left-2.5 h-3.5 w-3.5 -translate-y-1/2 text-zinc-400"
            aria-hidden="true"
          />
          <input
            type="text"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder={t("routing.searchPlaceholder")}
            aria-label={t("routing.searchAria")}
            className="field-input h-8 w-full py-0 pr-7 pl-8"
          />
          {search && (
            <button
              type="button"
              onClick={() => setSearch("")}
              aria-label={t("common.clearSearch")}
              className="absolute top-1/2 right-1.5 -translate-y-1/2 rounded p-1 text-zinc-400 transition hover:bg-zinc-200/70 hover:text-zinc-700 dark:hover:bg-zinc-700 dark:hover:text-zinc-200"
            >
              <X className="h-3 w-3" aria-hidden="true" />
            </button>
          )}
        </div>

        <SelectMenu
          ariaLabel={t("routing.agentFilterAria")}
          value={agentFilter}
          onChange={(v) => setAgentFilter(v as "all" | TargetAgentId)}
          options={[
            {
              value: "all",
              label: t("routing.agentAll"),
              icon: <Bot className="h-3.5 w-3.5 text-zinc-400" aria-hidden="true" />,
              badge: stats.total,
            },
            ...agentBindings.map((ab) => ({
              value: ab.agentId,
              label: ab.name,
              icon: <AgentBrandIcon agentId={ab.agentId} size="xs" />,
              badge: traceCountByAgent.get(ab.agentId) ?? 0,
            })),
          ]}
        />

        <SelectMenu
          ariaLabel={t("logs.toolAria")}
          value={toolFilter}
          onChange={setToolFilter}
          options={[
            {
              value: "all",
              label: t("logs.toolAll"),
              icon: <Layers className="h-3.5 w-3.5 text-zinc-400" aria-hidden="true" />,
              badge: stats.total,
            },
            ...toolFilterItems.map((item) => ({
              value: item.toolId,
              label: item.label,
              icon: <UpstreamMemberIcon toolId={item.toolId} size="xs" />,
              badge: item.count,
            })),
          ]}
        />

        <SegmentedControl
          options={[
            { value: "all", label: t("routing.filterAll"), badge: stats.total },
            {
              value: "success",
              label: t("routing.filterDirect"),
              badge: stats.directSuccessCount,
            },
            {
              value: "failover_success",
              label: t("routing.filterFailover"),
              badge: stats.failovers,
            },
            { value: "failed", label: t("routing.filterFailed"), badge: stats.failedCount },
          ]}
          value={statusFilter}
          onChange={(next) => setStatusFilter(next as RoutingStatusFilter)}
          ariaLabel={t("routing.filterAria")}
          size="sm"
        />

        {hasActiveFilter && (
          <button
            type="button"
            onClick={() => {
              setSearch("");
              setAgentFilter("all");
              setToolFilter("all");
              setStatusFilter("all");
            }}
            className="btn btn-xs btn-secondary h-8 whitespace-nowrap px-2.5"
          >
            {t("common.reset")}
          </button>
        )}
      </section>

      {/* 3. 左右主从观测主体：左侧高频流水列表 + 右侧固定决策详情检视器 */}
      <div
        ref={subViewRef}
        className="flex min-h-0 flex-1 flex-col @3xl:grid @3xl:grid-cols-[minmax(0,1fr)_360px] @5xl:grid-cols-[minmax(0,1fr)_410px]"
      >
        {/* 左侧流水列表 */}
        <div
          className="min-h-0 flex-1 divide-y divide-zinc-100 @3xl:overflow-y-auto dark:divide-zinc-800/80"
        >
          {filteredTraces.map((trace) => {
            const isSelected = selectedTrace?.id === trace.id;
            const isInlineOpen = selectedId === trace.id;
            const agentMeta = agentById.get(trace.agentId);
            const statusDotClass =
              trace.status === "failed"
                ? "dot-danger"
                : trace.status === "failover_success"
                  ? "dot-warn"
                  : "dot-success";

            const ttftHeatClass =
              trace.ttftMs <= 0
                ? "text-zinc-500 dark:text-zinc-400"
                : trace.ttftMs < 800
                  ? "text-emerald-600 dark:text-emerald-400"
                  : trace.ttftMs <= 2500
                    ? "text-amber-600 dark:text-amber-400"
                    : "text-rose-600 dark:text-rose-400";

            return (
              <div
                key={trace.id}
                data-trace-row
                className={
                  isSelected
                    ? "qwt-rail-active relative bg-brand-500/[0.05] dark:bg-brand-500/[0.08]"
                    : `${arrivedIds.has(trace.id) ? "qwt-row-arrive " : ""}${
                        trace.status === "failed"
                          ? "border-l-2 border-l-rose-500/70 bg-rose-500/[0.03] dark:border-l-rose-400/70"
                          : ""
                      }`.trim()
                }
              >
                <button
                  type="button"
                  aria-expanded={isInlineOpen}
                  onClick={() => {
                    userToggledRef.current = true;
                    const isNarrow = rootRef.current ? rootRef.current.clientWidth < 768 : false;
                    setSelectedId(isNarrow && isInlineOpen ? null : trace.id);
                  }}
                  className="flex w-full flex-col gap-1.5 px-3.5 py-2.5 text-left transition-colors hover:bg-zinc-50/80 dark:hover:bg-zinc-800/40"
                >
                  <div className="flex w-full items-center justify-between gap-2">
                    <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-1.5 gap-y-1">
                      <span className={`h-2 w-2 shrink-0 rounded-full ${statusDotClass}`} />
                      <span className="inline-flex shrink-0 items-center gap-1">
                        <AgentBrandIcon agentId={trace.agentId} size="xs" />
                        <span className="text-body font-semibold text-zinc-900 dark:text-zinc-100">
                          {agentMeta?.name ?? trace.agentId}
                        </span>
                      </span>
                      <ArrowRight className="h-3 w-3 shrink-0 text-zinc-400" aria-hidden="true" />
                      <code
                        className="max-w-full truncate rounded-inner border border-brand-500/25 tone-brand px-1.5 py-0.5 font-mono text-label-xs font-semibold"
                        title={trace.requestedModel}
                      >
                        {formatModelIdForDisplay(trace.requestedModel)}
                      </code>
                      <ArrowRight className="h-3 w-3 shrink-0 text-zinc-400" aria-hidden="true" />
                      <span className="inline-flex min-w-0 items-center gap-1">
                        <UpstreamMemberIcon toolId={trace.finalToolId} size="xs" />
                        <span className="truncate text-body font-medium text-zinc-800 dark:text-zinc-200">
                          {localizeRoutingText(trace.finalAccountLabel)}
                        </span>
                      </span>
                    </div>

                    <div className="flex shrink-0 items-center gap-1.5">
                      {renderStatusBadge(trace)}
                      <span className="text-zinc-400 @3xl:hidden">
                        {isInlineOpen ? (
                          <ChevronUp className="h-4 w-4" aria-hidden="true" />
                        ) : (
                          <ChevronDown className="h-4 w-4" aria-hidden="true" />
                        )}
                      </span>
                    </div>
                  </div>

                  {/* 时序三件套：首字延迟热力着色 / 总耗时 / Token */}
                  <div className="flex w-full flex-wrap items-center gap-x-2.5 gap-y-0.5 pl-3.5 text-label-xs text-zinc-500 dark:text-zinc-400">
                    <span className="font-mono tabular-nums">{trace.timestamp}</span>
                    <span className="badge badge-neutral">
                      {localizeBackendError(trace.poolName)}
                    </span>
                    <span className={`font-mono font-medium tabular-nums ${ttftHeatClass}`}>TTFT {trace.ttftMs}ms</span>
                    <span className="font-mono tabular-nums">
                      {t("routing.metaTotalLatency", { ms: trace.durationMs ?? trace.ttftMs })}
                    </span>
                    <span className="font-mono tabular-nums">
                      {formatNumber(trace.totalTokens)} tok
                    </span>
                    <span className="tabular-nums">
                      {t("routing.steps", { count: trace.attempts.length })}
                    </span>
                  </div>
                </button>

                {/* 窄窗下（< @3xl）保留行内展开详情 */}
                {isInlineOpen && (
                  <div className="border-t border-zinc-200/70 bg-zinc-50/70 px-3.5 py-2.5 dark:border-zinc-800 dark:bg-zinc-950/50 @3xl:hidden">
                    <TraceInspectorContent
                      trace={trace}
                      agentName={agentMeta?.name ?? trace.agentId}
                    />
                  </div>
                )}
              </div>
            );
          })}

          {filteredTraces.length === 0 && (
            <div className="empty-state">
              {!isWorkspaceReady ? (
                <>
                  <span className="empty-state-icon">
                    <Activity className="h-4 w-4" aria-hidden="true" />
                  </span>
                  <p className="empty-state-desc">{t("routing.readingTraces")}</p>
                </>
              ) : hasActiveFilter ? (
                <>
                  <span className="empty-state-icon">
                    <SearchX className="h-4 w-4" aria-hidden="true" />
                  </span>
                  <p className="empty-state-title">{t("routing.emptyFilteredTitle")}</p>
                  <button
                    type="button"
                    onClick={() => {
                      setSearch("");
                      setAgentFilter("all");
                      setToolFilter("all");
                      setStatusFilter("all");
                    }}
                    className="btn btn-sm btn-secondary mt-1"
                  >
                    {t("dashboard.clearFilters")}
                  </button>
                </>
              ) : (
                <>
                  <span className="empty-state-icon">
                    <Zap className="h-4 w-4" aria-hidden="true" />
                  </span>
                  <p className="empty-state-title">{t("routing.emptyTitle")}</p>
                  <p className="empty-state-desc">{t("routing.emptyDescFull")}</p>
                  <button
                    type="button"
                    onClick={() => onOpenSimulation()}
                    className="btn btn-sm btn-primary mt-1 gap-1.5"
                  >
                    <Play className="h-3.5 w-3.5" aria-hidden="true" />
                    {t("routing.runSimBtn")}
                  </button>
                </>
              )}
            </div>
          )}
        </div>

        {/* 右侧固定决策检视面板（@3xl+ 展示，独立滚动） */}
        <aside
          aria-label={t("routing.panelAria")}
          className="hidden min-h-0 flex-col border-l border-zinc-200/80 bg-zinc-50/55 dark:border-zinc-800 dark:bg-zinc-950/40 @3xl:flex"
        >
          {selectedTrace ? (
            <>
              <div className="shrink-0 border-b border-zinc-200/80 bg-white/80 px-3.5 py-2.5 dark:border-zinc-800 dark:bg-zinc-900/70">
                <div className="flex items-center justify-between gap-2">
                  <div className="flex min-w-0 items-center gap-1.5">
                    <AgentBrandIcon agentId={selectedTrace.agentId} size="xs" />
                    <span className="truncate text-body font-semibold text-zinc-900 dark:text-zinc-100">
                      {agentById.get(selectedTrace.agentId)?.name ?? selectedTrace.agentId}
                    </span>
                  </div>
                  <div className="flex shrink-0 items-center gap-1.5">
                    {/* 用自绘 Tooltip 取代原生 title：
                        原生 title 有 ~800ms 延迟、样式不可控、且键盘用户
                        拿不到；自绘版延迟 120ms 且读屏可读。 */}
                    <Tooltip content={t("routing.copyDiagTitle")} side="top">
                      <button
                        type="button"
                        onClick={() => copyTraceSummary(selectedTrace)}
                        className="btn btn-xs btn-ghost gap-1"
                      >
                        {copiedTraceId === selectedTrace.id ? (
                          <Check className="qwt-check-pop h-3 w-3 text-emerald-500" aria-hidden="true" />
                        ) : (
                          <Copy className="h-3 w-3" aria-hidden="true" />
                        )}
                        {copiedTraceId === selectedTrace.id
                          ? t("common.copied")
                          : t("routing.copyDiagBtn")}
                      </button>
                    </Tooltip>
                    {renderStatusBadge(selectedTrace)}
                  </div>
                </div>
                <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-label-xs text-zinc-500 dark:text-zinc-400">
                  <span className="truncate font-medium text-zinc-600 dark:text-zinc-300">
                    {localizeBackendError(selectedTrace.poolName)}
                  </span>
                  <span aria-hidden="true" className="text-zinc-400">·</span>
                  <span className="font-mono">{selectedTrace.timestamp}</span>
                  <span className="font-mono">TTFT {selectedTrace.ttftMs}ms</span>
                  <span className="font-mono">
                    {t("routing.metaTotalLatency", {
                      ms: selectedTrace.durationMs ?? selectedTrace.ttftMs,
                    })}
                  </span>
                  <span className="font-mono">{formatNumber(selectedTrace.totalTokens)} tok</span>
                </div>
              </div>
              <div className="min-h-0 flex-1 overflow-y-auto p-3.5">
                <TraceInspectorContent
                  trace={selectedTrace}
                  agentName={
                    agentById.get(selectedTrace.agentId)?.name ?? selectedTrace.agentId
                  }
                />
              </div>
            </>
          ) : (
            <div className="empty-state flex-1">
              <span className="empty-state-icon">
                <Activity className="h-4 w-4" aria-hidden="true" />
              </span>
              <p className="empty-state-desc">{t("routing.panelEmptyHint")}</p>
            </div>
          )}
        </aside>
      </div>
        </>
      )}
    </div>
  );
}
