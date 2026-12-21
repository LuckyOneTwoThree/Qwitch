import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronUp,
  ExternalLink,
  Eye,
  EyeOff,
  Minimize2,
  MonitorOff,
  PauseCircle,
  Play,
  PlugZap,
  Power,
  RotateCcw,
  Sparkles,
  X,
  Zap,
} from "lucide-react";
import { useI18n } from "../i18n";
import { localizeBackendError } from "../i18n/backendErrors";
import { AgentBrandIcon, UpstreamMemberIcon } from "../components/AgentBrandIcon";
import {
  capsuleHide,
  capsuleOpenMainTarget,
  capsuleSetExcludeCapture,
  capsuleSetMode,
  cockpitClearOverride,
  cockpitDismissAlert,
  cockpitGetSnapshot,
  cockpitPauseAgent,
  cockpitQuickSwitch,
  cockpitResumeAgent,
  cockpitSelectPlan,
  cockpitToggleGateway,
  type CapsuleMode,
} from "../components/cockpit/cockpitApi";
import type {
  CockpitAlertDto,
  CockpitHealthLevel,
  CockpitSnapshot,
  ConnectedAgentSummary,
} from "../types/qwitch";

const HEALTH_DOT_CLASS: Record<CockpitHealthLevel, string> = {
  idle: "bg-zinc-400 dark:bg-zinc-500",
  ok: "bg-emerald-500",
  warn: "bg-amber-500",
  critical: "bg-rose-500",
  error: "bg-red-600",
};

const AGENT_STATUS_BADGE_CLASS: Record<ConnectedAgentSummary["status"], string> = {
  in_flight:
    "bg-emerald-100 text-emerald-800 dark:bg-emerald-950/70 dark:text-emerald-300",
  active: "bg-sky-100 text-sky-800 dark:bg-sky-950/70 dark:text-sky-300",
  paused: "bg-rose-100 text-rose-800 dark:bg-rose-950/70 dark:text-rose-300",
  drifted: "bg-amber-100 text-amber-800 dark:bg-amber-950/70 dark:text-amber-300",
  idle: "bg-zinc-100 text-zinc-600 dark:bg-zinc-800 dark:text-zinc-400",
};

const SCOPED_ACCOUNTS_COLLAPSED_LIMIT = 3;

function formatShortTime(iso?: string | null): string | null {
  if (!iso) return null;
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return null;
  return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

function progressBarColor(pct: number): string {
  if (pct <= 15) return "bg-rose-500";
  if (pct <= 35) return "bg-amber-500";
  return "bg-emerald-500";
}

function quotaTextColor(pct?: number | null): string {
  if (pct === undefined || pct === null) return "text-zinc-700 dark:text-zinc-200";
  if (pct <= 15) return "text-rose-600 dark:text-rose-400";
  if (pct <= 35) return "text-amber-600 dark:text-amber-400";
  return "text-emerald-600 dark:text-emerald-400";
}

function splitQuotaParts(quotaText: string): { primary: string; secondary: string | null } {
  const trimmed = quotaText.trim();
  const match = trimmed.match(/^(\d+%)\s*\(([^)]+)\)$/);
  if (match) {
    return {
      primary: match[1],
      secondary: match[2].replace(/\s*\/\s*/, " / "),
    };
  }
  return { primary: trimmed, secondary: null };
}

function compactQuota(text?: string | null): string | null {
  if (!text) return null;
  const trimmed = text.trim();
  if (!trimmed || trimmed === "--") return null;
  const pctMatch = trimmed.match(/^(\d+%)/);
  if (pctMatch) return pctMatch[1];
  return trimmed.length > 12 ? `${trimmed.slice(0, 12)}…` : trimmed;
}

function formatModelDisplayName(modelId: string): string {
  const slashIdx = modelId.indexOf("/");
  if (slashIdx > 0 && slashIdx < modelId.length - 1) {
    return modelId.slice(slashIdx + 1);
  }
  return modelId;
}

function formatTtftSec(ms?: number | null): string | null {
  if (ms === undefined || ms === null || !Number.isFinite(ms) || ms <= 0) return null;
  return (ms / 1000).toFixed(1);
}

export interface CapsuleWindowProps {
  initialSnapshot?: CockpitSnapshot | null;
  initialMode?: CapsuleMode;
  initialExcludeCapture?: boolean;
  previewMode?: boolean;
  onModeChange?: (mode: CapsuleMode) => void;
  onOpenMainPreview?: (target?: { nav?: string; agentId?: string }) => void;
}

export function CapsuleWindow({
  initialSnapshot,
  initialMode = "docked_right",
  initialExcludeCapture = false,
  previewMode = false,
  onModeChange,
  onOpenMainPreview,
}: CapsuleWindowProps) {
  const { t } = useI18n();
  const [snapshot, setSnapshot] = useState<CockpitSnapshot | null>(initialSnapshot ?? null);
  const [mode, setMode] = useState<CapsuleMode>(initialMode);
  const [excludeCapture, setExcludeCapture] = useState<boolean>(initialExcludeCapture);
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [feedbackMsg, setFeedbackMsg] = useState<string | null>(null);
  const [explicitFocus, setExplicitFocus] = useState<string | null>(null);
  const [showAllAccounts, setShowAllAccounts] = useState(false);

  const dockSideRef = useRef<"left" | "right">(
    initialMode === "docked_left" ? "left" : "right"
  );
  const dragStartRef = useRef<{ x: number; y: number; startedDrag: boolean } | null>(null);
  const hoverTimerRef = useRef<number | null>(null);
  const feedbackTimerRef = useRef<number | null>(null);
  const lastSyncedContextRef = useRef<string | null>(null);
  const expandedHeaderRef = useRef<HTMLDivElement | null>(null);
  const expandedErrorRef = useRef<HTMLDivElement | null>(null);
  const expandedBodyRef = useRef<HTMLDivElement | null>(null);
  const lastRequestedHeightRef = useRef<number>(360);
  const isTauri =
    !previewMode && typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

  useEffect(() => {
    return () => {
      if (hoverTimerRef.current !== null) {
        window.clearTimeout(hoverTimerRef.current);
        hoverTimerRef.current = null;
      }
      if (feedbackTimerRef.current !== null) {
        window.clearTimeout(feedbackTimerRef.current);
        feedbackTimerRef.current = null;
      }
    };
  }, []);

  const flashFeedback = useCallback((msg: string) => {
    setFeedbackMsg(msg);
    if (feedbackTimerRef.current !== null) {
      window.clearTimeout(feedbackTimerRef.current);
    }
    feedbackTimerRef.current = window.setTimeout(() => {
      feedbackTimerRef.current = null;
      setFeedbackMsg(null);
    }, 1800);
  }, []);

  useEffect(() => {
    setExcludeCapture(initialExcludeCapture);
  }, [initialExcludeCapture]);

  useEffect(() => {
    if (initialSnapshot !== undefined) {
      setSnapshot(initialSnapshot);
      return;
    }
    if (!isTauri) {
      void cockpitGetSnapshot()
        .then((snap) => setSnapshot(snap))
        .catch(() => {});
      return;
    }

    let disposed = false;
    let refreshTimer: number | null = null;
    const scheduleRefresh = () => {
      if (disposed) return;
      if (refreshTimer !== null) window.clearTimeout(refreshTimer);
      refreshTimer = window.setTimeout(() => {
        refreshTimer = null;
        if (disposed) return;
        void cockpitGetSnapshot()
          .then((snap) => {
            if (!disposed) setSnapshot(snap);
          })
          .catch(() => {});
      }, 200);
    };

    void cockpitGetSnapshot()
      .then((snap) => {
        if (!disposed) setSnapshot(snap);
      })
      .catch((err) => {
        if (!disposed) setErrorMsg(localizeBackendError(String(err)));
      });

    let unlistenSnap: (() => void) | undefined;
    let unlistenAlert: (() => void) | undefined;
    let unlistenMode: (() => void) | undefined;
    let unlistenWorkspace: (() => void) | undefined;
    let unlistenAccount: (() => void) | undefined;

    void listen<CockpitSnapshot>("cockpit://snapshot", (event) => {
      if (!disposed) setSnapshot(event.payload);
    }).then((fn) => {
      if (disposed) fn();
      else unlistenSnap = fn;
    });

    void listen<CockpitAlertDto>("cockpit://alert", (event) => {
      if (disposed) return;
      setSnapshot((prev) => {
        if (!prev) return prev;
        const deduped = prev.activeAlerts.filter((a) => a.dedupKey !== event.payload.dedupKey);
        return { ...prev, activeAlerts: [event.payload, ...deduped].slice(0, 10) };
      });
    }).then((fn) => {
      if (disposed) fn();
      else unlistenAlert = fn;
    });

    void listen<CapsuleMode>("capsule://mode", (event) => {
      if (!disposed) {
        if (event.payload === "docked_left") dockSideRef.current = "left";
        else if (event.payload === "docked_right") dockSideRef.current = "right";
        setMode(event.payload);
      }
    }).then((fn) => {
      if (disposed) fn();
      else unlistenMode = fn;
    });

    void listen("qwitch://pool-workspace-updated", scheduleRefresh).then((fn) => {
      if (disposed) fn();
      else unlistenWorkspace = fn;
    });

    void listen("qwitch://account-updated", scheduleRefresh).then((fn) => {
      if (disposed) fn();
      else unlistenAccount = fn;
    });

    return () => {
      disposed = true;
      if (refreshTimer !== null) window.clearTimeout(refreshTimer);
      unlistenSnap?.();
      unlistenAlert?.();
      unlistenMode?.();
      unlistenWorkspace?.();
      unlistenAccount?.();
    };
  }, [initialSnapshot, isTauri]);

  const applyMode = useCallback(
    async (nextMode: CapsuleMode, expandedHeight?: number) => {
      if (nextMode === "docked_left") dockSideRef.current = "left";
      else if (nextMode === "docked_right") dockSideRef.current = "right";
      setMode(nextMode);
      onModeChange?.(nextMode);
      if (!isTauri) return;
      try {
        await capsuleSetMode(nextMode, expandedHeight);
      } catch (err) {
        setErrorMsg(localizeBackendError(String(err)));
      }
    },
    [isTauri, onModeChange]
  );

  const collapseToEdge = useCallback(() => {
    const target: CapsuleMode =
      dockSideRef.current === "left" ? "docked_left" : "docked_right";
    return applyMode(target);
  }, [applyMode]);

  useEffect(() => {
    if (mode !== "expanded") return;
    if (isTauri && initialSnapshot === undefined) {
      void cockpitGetSnapshot()
        .then((snap) => setSnapshot(snap))
        .catch(() => {});
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        void collapseToEdge();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [collapseToEdge, mode, isTauri, initialSnapshot]);

  const connectedAgents = useMemo(
    () => snapshot?.connectedAgents ?? [],
    [snapshot?.connectedAgents]
  );
  const gatewayRunning = snapshot?.gatewayRunning ?? true;
  const gatewayPort = snapshot?.gatewayPort ?? 8187;

  // 默认聚焦策略：并发在飞 >1 个时落在 "all" 总览；否则聚焦首个活跃/已接入 Agent；不覆盖用户手动选择。
  const effectiveFocus = useMemo(() => {
    if (connectedAgents.length === 0) return "none";
    if (
      explicitFocus &&
      (explicitFocus === "all" || connectedAgents.some((a) => a.agentId === explicitFocus))
    ) {
      return explicitFocus;
    }
    if (connectedAgents.length === 1) return connectedAgents[0].agentId;
    const liveCount = connectedAgents.filter((a) => a.inFlightCount > 0).length;
    if (liveCount > 1) return "all";
    return connectedAgents[0].agentId;
  }, [connectedAgents, explicitFocus]);

  const focusedAgent = useMemo(
    () =>
      effectiveFocus !== "all" && effectiveFocus !== "none"
        ? (connectedAgents.find((a) => a.agentId === effectiveFocus) ?? null)
        : null,
    [connectedAgents, effectiveFocus]
  );

  useEffect(() => {
    if (mode !== "expanded" || !isTauri) return;
    const headerEl = expandedHeaderRef.current;
    const errorEl = expandedErrorRef.current;
    const bodyEl = expandedBodyRef.current;
    if (!bodyEl) return;

    const timer = window.setTimeout(() => {
      const headerH = headerEl?.offsetHeight ?? 40;
      const errorH = errorEl?.offsetHeight ?? 0;
      const bodyH = bodyEl.scrollHeight;
      const desiredH = Math.max(220, Math.min(460, Math.ceil(headerH + errorH + bodyH + 14)));
      if (Math.abs(desiredH - lastRequestedHeightRef.current) > 12) {
        lastRequestedHeightRef.current = desiredH;
        void capsuleSetMode("expanded", desiredH).catch(() => {});
      }
    }, 80);

    return () => window.clearTimeout(timer);
  }, [mode, isTauri, snapshot, errorMsg, effectiveFocus, showAllAccounts]);

  const runSnapshotAction = useCallback(
    async (key: string, fn: () => Promise<CockpitSnapshot>, successMsg?: string) => {
      setBusyKey(key);
      setErrorMsg(null);
      try {
        const next = await fn();
        setSnapshot(next);
        if (successMsg) flashFeedback(successMsg);
      } catch (err) {
        setErrorMsg(localizeBackendError(String(err)));
      } finally {
        setBusyKey(null);
      }
    },
    [flashFeedback]
  );

  const handleSelectAgent = useCallback(
    (agent: ConnectedAgentSummary) => {
      setExplicitFocus(agent.agentId);
      setShowAllAccounts(false);
      lastSyncedContextRef.current = `${agent.activePoolId ?? ""}::${agent.agentId}`;
      void runSnapshotAction(`plan:${agent.agentId}:${agent.activePoolId ?? ""}`, () =>
        cockpitSelectPlan(agent.activePoolId ?? null, agent.agentId)
      );
    },
    [runSnapshotAction]
  );

  // 打开展开态时自动把当前聚焦 Agent（及其方案）同步给后端，避免首次打开或共享方案时读到旧模型。
  useEffect(() => {
    if (mode !== "expanded" || !isTauri || !focusedAgent || !snapshot) return;
    const targetPoolId = focusedAgent.activePoolId ?? null;
    const syncKey = `${targetPoolId ?? ""}::${focusedAgent.agentId}`;
    const alreadySynced =
      snapshot.selectedAgentId === focusedAgent.agentId &&
      (!targetPoolId || snapshot.selectedPoolId === targetPoolId);
    if (alreadySynced || lastSyncedContextRef.current === syncKey) return;
    lastSyncedContextRef.current = syncKey;
    void cockpitSelectPlan(targetPoolId, focusedAgent.agentId)
      .then((next) => setSnapshot(next))
      .catch(() => {});
  }, [mode, isTauri, focusedAgent, snapshot]);

  const handleOpenMain = useCallback(
    async (target?: { nav?: string; agentId?: string }) => {
      if (onOpenMainPreview) {
        onOpenMainPreview(target);
        return;
      }
      try {
        await capsuleOpenMainTarget(target);
      } catch (err) {
        setErrorMsg(localizeBackendError(String(err)));
      }
    },
    [onOpenMainPreview]
  );

  const handleToggleCapture = useCallback(async () => {
    const next = !excludeCapture;
    setExcludeCapture(next);
    setErrorMsg(null);
    try {
      await capsuleSetExcludeCapture(next);
    } catch (err) {
      setExcludeCapture(!next);
      setErrorMsg(localizeBackendError(String(err)));
    }
  }, [excludeCapture]);

  const handleHeaderPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!isTauri || (e.target as HTMLElement).closest("button, a, select, input")) return;
    void import("@tauri-apps/api/window")
      .then(({ getCurrentWindow }) => getCurrentWindow().startDragging())
      .catch(() => {});
  };

  const handleEdgePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    dragStartRef.current = { x: e.screenX, y: e.screenY, startedDrag: false };
  };

  const handleEdgePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const start = dragStartRef.current;
    if (!start || start.startedDrag) return;
    const dx = Math.abs(e.screenX - start.x);
    const dy = Math.abs(e.screenY - start.y);
    if (dx > 4 || dy > 4) {
      start.startedDrag = true;
      if (hoverTimerRef.current !== null) {
        window.clearTimeout(hoverTimerRef.current);
        hoverTimerRef.current = null;
      }
      if (isTauri) {
        void import("@tauri-apps/api/window")
          .then(({ getCurrentWindow }) => getCurrentWindow().startDragging())
          .catch(() => {});
      }
    }
  };

  const handleEdgePointerUp = () => {
    if (hoverTimerRef.current !== null) {
      window.clearTimeout(hoverTimerRef.current);
      hoverTimerRef.current = null;
    }
    const start = dragStartRef.current;
    dragStartRef.current = null;
    if (start && !start.startedDrag) {
      void applyMode("expanded", 360);
    }
  };

  const agentStatusLabel = (agent: ConnectedAgentSummary): string => {
    switch (agent.status) {
      case "in_flight":
        return t("cockpit.capsule.agentInFlight", { count: agent.inFlightCount });
      case "paused":
        return t("cockpit.capsule.agentPaused");
      case "drifted":
        return t("cockpit.capsule.agentDrifted");
      case "active":
        return t("cockpit.capsule.agentActive");
      default:
        return t("cockpit.capsule.agentIdle");
    }
  };

  const healthLevel: CockpitHealthLevel = !gatewayRunning
    ? "idle"
    : (snapshot?.healthLevel ?? "idle");
  const dotClass = HEALTH_DOT_CLASS[healthLevel];
  const hasInFlight = (snapshot?.inFlightRequests.length ?? 0) > 0;
  const pausedCount = snapshot?.pausedAgents.length ?? 0;
  const bottleneck = snapshot?.bottleneck ?? null;
  const resetShort = formatShortTime(bottleneck?.resetAt);
  const fetchedShort = formatShortTime(bottleneck?.fetchedAt);

  // 当前聚焦 Agent 的主卡信息（优先与该 Agent 绑定的方案瓶颈/实测出口对齐）
  const activePoolId = focusedAgent?.activePoolId ?? snapshot?.selectedPoolId ?? null;
  const bottleneckMatchesFocus =
    bottleneck !== null && (!activePoolId || bottleneck.poolId === activePoolId);
  const heroBottleneck = bottleneckMatchesFocus ? bottleneck : null;

  const scopedAccounts = useMemo(() => {
    const all = snapshot?.miniAccounts ?? [];
    const heroId =
      heroBottleneck?.accountId ?? focusedAgent?.activeAccountId ?? null;
    const filtered = activePoolId
      ? all.filter((acc) => !acc.poolIds || acc.poolIds.length === 0 || acc.poolIds.includes(activePoolId))
      : all;
    return filtered
      .filter((acc) => acc.accountId !== heroId)
      .sort((a, b) => {
        const aClaim = a.claimStatus === "available" ? 0 : 1;
        const bClaim = b.claimStatus === "available" ? 0 : 1;
        if (aClaim !== bClaim) return aClaim - bClaim;
        const aPct = a.hasTotal && a.remainingPercent != null ? a.remainingPercent : 101;
        const bPct = b.hasTotal && b.remainingPercent != null ? b.remainingPercent : 101;
        if (aPct !== bPct) return aPct - bPct;
        return a.label.localeCompare(b.label);
      });
  }, [snapshot?.miniAccounts, activePoolId, heroBottleneck?.accountId, focusedAgent?.activeAccountId]);

  const displayedScopedAccounts = showAllAccounts
    ? scopedAccounts
    : scopedAccounts.slice(0, SCOPED_ACCOUNTS_COLLAPSED_LIMIT);
  const hiddenAccountCount = Math.max(
    0,
    scopedAccounts.length - SCOPED_ACCOUNTS_COLLAPSED_LIMIT
  );

  // 过滤当前视角相关的 Override / Alert
  const visibleOverrides = useMemo(() => {
    const list = snapshot?.activeOverrides ?? [];
    if (effectiveFocus === "all" || !activePoolId) return list;
    return list.filter((ov) => ov.poolId === activePoolId);
  }, [snapshot?.activeOverrides, effectiveFocus, activePoolId]);

  const visibleAlerts = useMemo(() => {
    const list = snapshot?.activeAlerts ?? [];
    if (effectiveFocus === "all" || !activePoolId) return list;
    return list.filter((a) => !a.poolId || a.poolId === activePoolId);
  }, [snapshot?.activeAlerts, effectiveFocus, activePoolId]);

  // 主卡正在显示的账号如果正是生效中的临时指定，合并进主卡展示，避免上方重复挂一条提示条。
  const heroOverride = useMemo(() => {
    if (!focusedAgent || !heroBottleneck) return null;
    return (
      visibleOverrides.find(
        (ov) =>
          ov.effective &&
          ov.poolId === heroBottleneck.poolId &&
          ov.modelId === heroBottleneck.modelId &&
          ov.pinnedAccountId === heroBottleneck.accountId
      ) ?? null
    );
  }, [focusedAgent, heroBottleneck, visibleOverrides]);

  const standaloneOverrides = useMemo(
    () =>
      heroOverride
        ? visibleOverrides.filter(
            (ov) =>
              !(
                ov.poolId === heroOverride.poolId &&
                ov.modelId === heroOverride.modelId
              )
          )
        : visibleOverrides,
    [visibleOverrides, heroOverride]
  );

  // 贴边把手态（两态一步呼出：取消中间胶囊态，悬停 180ms 或点击直达展开驾驶舱，拖拽超过 4px 改位置并自动吸附左右边）
  if (mode === "docked_left" || mode === "docked_right" || mode === "collapsed") {
    const isLeft = mode === "docked_left" || (mode === "collapsed" && dockSideRef.current === "left");
    return (
      <div
        className={`flex h-screen w-screen items-center bg-transparent ${
          isLeft ? "justify-start" : "justify-end"
        }`}
      >
        <div
          role="button"
          tabIndex={0}
          onPointerDown={handleEdgePointerDown}
          onPointerMove={handleEdgePointerMove}
          onPointerUp={handleEdgePointerUp}
          onMouseEnter={() => {
            if (dragStartRef.current) return;
            if (hoverTimerRef.current !== null) {
              window.clearTimeout(hoverTimerRef.current);
            }
            hoverTimerRef.current = window.setTimeout(() => {
              hoverTimerRef.current = null;
              if (!dragStartRef.current) {
                void applyMode("expanded", 360);
              }
            }, 180);
          }}
          onMouseLeave={() => {
            if (hoverTimerRef.current !== null) {
              window.clearTimeout(hoverTimerRef.current);
              hoverTimerRef.current = null;
            }
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              void applyMode("expanded", 360);
            }
          }}
          aria-label={t("cockpit.capsule.edgeHandleAria")}
          title={
            !gatewayRunning
              ? t("cockpit.capsule.gatewayStopped")
              : pausedCount > 0
                ? t("cockpit.capsule.pausedCount", { count: pausedCount })
                : t("cockpit.capsule.edgeHandleAria")
          }
          className={`capsule-surface relative flex h-[68px] w-[14px] cursor-pointer select-none items-center justify-center opacity-90 transition-opacity hover:opacity-100 ${
            isLeft ? "rounded-r-full rounded-l-none" : "rounded-l-full rounded-r-none"
          }`}
        >
          <span
            className={`h-8 w-1 rounded-full ${dotClass} ${
              hasInFlight && gatewayRunning ? "animate-pulse" : ""
            }`}
          />
          {pausedCount > 0 && (
            <span
              className="absolute top-2 h-1.5 w-1.5 rounded-full bg-rose-500"
              aria-hidden="true"
            />
          )}
        </div>
      </div>
    );
  }

  // 展开驾驶舱态（清晰三区：顶栏网关状态 + Agent 聚焦栏 + 当前作用域控制面）
  return (
    <div className="h-screen w-screen bg-transparent p-1.5">
      <div className="capsule-surface flex h-full w-full flex-col overflow-hidden rounded-2xl text-xs text-zinc-900 dark:text-zinc-100">
        {/* Zone 1: Header (Gateway Status + Window Actions, draggable) */}
        <div
          ref={expandedHeaderRef}
          onPointerDown={handleHeaderPointerDown}
          className="flex shrink-0 cursor-grab select-none items-center justify-between gap-2 border-b border-zinc-200/80 px-3 py-2 active:cursor-grabbing dark:border-zinc-800"
        >
          <div className="flex min-w-0 items-center gap-1.5">
            <span
              className={`h-2 w-2 shrink-0 rounded-full ${
                gatewayRunning ? dotClass : "bg-zinc-400 dark:bg-zinc-600"
              } ${hasInFlight && gatewayRunning ? "animate-pulse" : ""}`}
              aria-hidden="true"
            />
            <span className="truncate font-semibold tabular-nums text-zinc-800 dark:text-zinc-100">
              {gatewayRunning
                ? t("cockpit.capsule.gatewayRunning", { port: gatewayPort })
                : t("cockpit.capsule.gatewayStopped")}
            </span>
            {!gatewayRunning && (
              <button
                type="button"
                disabled={busyKey === "gateway:toggle"}
                onClick={() =>
                  void runSnapshotAction(
                    "gateway:toggle",
                    () => cockpitToggleGateway(),
                    t("cockpit.capsule.actionGatewayStarted", { port: gatewayPort })
                  )
                }
                className="inline-flex shrink-0 items-center gap-1 rounded-full bg-emerald-600 px-2.5 py-0.5 text-[10px] font-medium text-white transition-colors hover:bg-emerald-700 disabled:opacity-60 dark:bg-emerald-500 dark:text-zinc-950 dark:hover:bg-emerald-400"
              >
                <Play className="h-2.5 w-2.5" aria-hidden="true" />
                {t("cockpit.capsule.startGatewayBtn")}
              </button>
            )}
          </div>

          <div className="flex shrink-0 items-center gap-0.5">
            {gatewayRunning && (
              <button
                type="button"
                aria-label={t("cockpit.capsule.stopGatewayAria")}
                title={t("cockpit.capsule.stopGatewayAria")}
                disabled={busyKey === "gateway:toggle"}
                onClick={() =>
                  void runSnapshotAction(
                    "gateway:toggle",
                    () => cockpitToggleGateway(),
                    t("cockpit.capsule.actionGatewayStopped")
                  )
                }
                className="flex h-6 w-6 items-center justify-center rounded-md text-zinc-500 transition-colors hover:bg-rose-100 hover:text-rose-700 disabled:opacity-60 dark:text-zinc-400 dark:hover:bg-rose-950/60 dark:hover:text-rose-300"
              >
                <Power className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            )}
            <button
              type="button"
              aria-pressed={excludeCapture}
              aria-label={
                excludeCapture
                  ? t("cockpit.capsule.captureProtectOn")
                  : t("cockpit.capsule.captureProtectOff")
              }
              title={
                excludeCapture
                  ? t("cockpit.capsule.captureProtectOn")
                  : t("cockpit.capsule.captureProtectOff")
              }
              onClick={() => void handleToggleCapture()}
              className={`flex h-6 w-6 items-center justify-center rounded-md transition-colors ${
                excludeCapture
                  ? "bg-brand-500/15 text-brand-600 dark:text-brand-300"
                  : "text-zinc-500 hover:bg-zinc-200/70 hover:text-zinc-800 dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
              }`}
            >
              {excludeCapture ? (
                <EyeOff className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <Eye className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </button>
            <button
              type="button"
              aria-label={t("cockpit.capsule.hideTitle")}
              title={t("cockpit.capsule.hideTitle")}
              onClick={() => {
                if (isTauri) {
                  void capsuleHide().catch(() => {});
                } else {
                  void collapseToEdge();
                }
              }}
              className="flex h-6 w-6 items-center justify-center rounded-md text-zinc-500 transition-colors hover:bg-zinc-200/70 hover:text-zinc-800 dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
            >
              <MonitorOff className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
            <button
              type="button"
              aria-label={t("cockpit.capsule.openMainTitle")}
              title={t("cockpit.capsule.openMainTitle")}
              onClick={() => void handleOpenMain()}
              className="flex h-6 w-6 items-center justify-center rounded-md text-zinc-500 transition-colors hover:bg-zinc-200/70 hover:text-zinc-800 dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
            >
              <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
            <button
              type="button"
              aria-label={t("cockpit.capsule.collapseAria")}
              title={t("cockpit.capsule.collapseAria")}
              onClick={() => void collapseToEdge()}
              className="flex h-6 w-6 items-center justify-center rounded-md text-zinc-500 transition-colors hover:bg-zinc-200/70 hover:text-zinc-800 dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
            >
              <Minimize2 className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          </div>
        </div>

        {/* Inline error feedback */}
        {errorMsg && (
          <div
            ref={expandedErrorRef}
            role="alert"
            className="flex shrink-0 items-center justify-between gap-2 border-b border-rose-200 bg-rose-50 px-3 py-1.5 text-[11px] text-rose-700 dark:border-rose-900/50 dark:bg-rose-950/60 dark:text-rose-200"
          >
            <span className="truncate">{errorMsg}</span>
            <button
              type="button"
              aria-label={t("cockpit.capsule.dismissError")}
              onClick={() => setErrorMsg(null)}
              className="shrink-0 rounded p-0.5 hover:bg-rose-200/60 dark:hover:bg-rose-900"
            >
              <X className="h-3 w-3" aria-hidden="true" />
            </button>
          </div>
        )}

        {/* Body */}
        <div
          ref={expandedBodyRef}
          className="min-h-0 flex-1 space-y-2.5 overflow-y-auto px-3 py-2.5"
        >
          {/* Transient action feedback */}
          {feedbackMsg && (
            <div
              role="status"
              className="flex items-center justify-center gap-1 rounded-lg bg-emerald-50 px-2 py-1 text-[11px] font-medium text-emerald-700 dark:bg-emerald-950/60 dark:text-emerald-300"
            >
              <Check className="h-3 w-3 shrink-0" aria-hidden="true" />
              <span className="truncate">{feedbackMsg}</span>
            </div>
          )}

          {/* Zone 2: Agent Focus Rail */}
          {connectedAgents.length > 1 && (
            <div className="no-scrollbar flex items-center gap-1 overflow-x-auto pb-0.5">
              <button
                type="button"
                aria-pressed={effectiveFocus === "all"}
                onClick={() => setExplicitFocus("all")}
                className={`inline-flex shrink-0 items-center gap-1 rounded-full px-2 py-1 text-[11px] font-medium transition-colors ${
                  effectiveFocus === "all"
                    ? "bg-zinc-900 text-white dark:bg-zinc-100 dark:text-zinc-900"
                    : "bg-zinc-100 text-zinc-600 hover:bg-zinc-200 dark:bg-zinc-800 dark:text-zinc-300 dark:hover:bg-zinc-700"
                }`}
              >
                {t("cockpit.capsule.allAgents", { count: connectedAgents.length })}
              </button>
              {connectedAgents.map((agent) => {
                const selected = effectiveFocus === agent.agentId;
                return (
                  <button
                    key={agent.agentId}
                    type="button"
                    aria-pressed={selected}
                    onClick={() => handleSelectAgent(agent)}
                    className={`inline-flex shrink-0 items-center gap-1.5 rounded-full border px-2 py-0.5 text-[11px] font-medium transition-colors ${
                      selected
                        ? "border-zinc-900 bg-zinc-900 text-white dark:border-zinc-100 dark:bg-zinc-100 dark:text-zinc-900"
                        : "border-zinc-200 bg-white text-zinc-700 hover:bg-zinc-50 dark:border-zinc-700 dark:bg-zinc-900 dark:text-zinc-200 dark:hover:bg-zinc-800"
                    }`}
                  >
                    <AgentBrandIcon agentId={agent.agentId} size="xs" />
                    <span className="max-w-[84px] truncate">{agent.agentName}</span>
                    {agent.inFlightCount > 0 ? (
                      <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-emerald-400" />
                    ) : agent.paused ? (
                      <span className="h-1.5 w-1.5 rounded-full bg-rose-500" />
                    ) : null}
                  </button>
                );
              })}
            </div>
          )}

          {/* Zone 3A: Empty State (no connected Agents) */}
          {connectedAgents.length === 0 && (
            <div className="space-y-2.5">
              <div className="rounded-xl border border-dashed border-zinc-200 bg-zinc-50/70 p-3 text-center dark:border-zinc-800 dark:bg-zinc-900/50">
                <PlugZap
                  className="mx-auto mb-1.5 h-5 w-5 text-zinc-400 dark:text-zinc-500"
                  aria-hidden="true"
                />
                <div className="font-semibold text-zinc-800 dark:text-zinc-100">
                  {t("cockpit.capsule.noAgentsTitle")}
                </div>
                <p className="mt-1 text-[11px] leading-relaxed text-zinc-500 dark:text-zinc-400">
                  {t("cockpit.capsule.noAgentsDesc")}
                </p>
                <button
                  type="button"
                  onClick={() => void handleOpenMain({ nav: "agents" })}
                  className="mt-2.5 inline-flex items-center gap-1 rounded-lg bg-zinc-900 px-3 py-1.5 text-[11px] font-medium text-white hover:bg-zinc-800 dark:bg-zinc-100 dark:text-zinc-900 dark:hover:bg-zinc-200"
                >
                  {t("cockpit.capsule.connectAgentBtn")}
                </button>
              </div>
              {bottleneck && (
                <div className="flex items-center justify-between gap-2 rounded-xl border border-zinc-200/80 bg-white px-3 py-2 dark:border-zinc-800 dark:bg-zinc-900">
                  <div className="flex min-w-0 items-center gap-2">
                    <UpstreamMemberIcon toolId={bottleneck.toolId} size="xs" />
                    <span className="truncate font-medium">{bottleneck.accountLabel}</span>
                  </div>
                  <span className="shrink-0 font-mono font-semibold">
                    {bottleneck.quotaText}
                  </span>
                </div>
              )}
            </div>
          )}

          {/* Zone 3B: Focused Agent Identity / Context Strip */}
          {focusedAgent &&
            (connectedAgents.length > 1 ? (
              <div className="flex items-center justify-between gap-2 px-0.5">
                <div className="flex min-w-0 items-center gap-1.5">
                  <span
                    className={`shrink-0 rounded-full px-1.5 py-0 text-[10px] font-medium ${
                      AGENT_STATUS_BADGE_CLASS[focusedAgent.status]
                    }`}
                  >
                    {agentStatusLabel(focusedAgent)}
                  </span>
                  {focusedAgent.activePoolName && (
                    <span className="truncate text-[11px] text-zinc-500 dark:text-zinc-400">
                      {t("cockpit.capsule.planLabel", {
                        plan: focusedAgent.activePoolName,
                      })}
                    </span>
                  )}
                </div>
                <button
                  type="button"
                  disabled={
                    busyKey ===
                    `${focusedAgent.paused ? "resume" : "pause"}:${focusedAgent.agentId}`
                  }
                  onClick={() =>
                    void runSnapshotAction(
                      `${focusedAgent.paused ? "resume" : "pause"}:${focusedAgent.agentId}`,
                      () =>
                        focusedAgent.paused
                          ? cockpitResumeAgent(focusedAgent.agentId)
                          : cockpitPauseAgent(focusedAgent.agentId),
                      focusedAgent.paused
                        ? t("cockpit.capsule.actionResumed", {
                            agent: focusedAgent.agentName,
                          })
                        : t("cockpit.capsule.actionPaused", {
                            agent: focusedAgent.agentName,
                          })
                    )
                  }
                  className={`inline-flex shrink-0 items-center gap-1 rounded-lg border px-2 py-0.5 text-[11px] font-medium transition-colors disabled:opacity-60 ${
                    focusedAgent.paused
                      ? "border-emerald-300 bg-emerald-50 text-emerald-700 hover:bg-emerald-100 dark:border-emerald-800 dark:bg-emerald-950/60 dark:text-emerald-300"
                      : "border-zinc-200 bg-white text-zinc-700 hover:bg-zinc-100 dark:border-zinc-700 dark:bg-zinc-800 dark:text-zinc-200 dark:hover:bg-zinc-700"
                  }`}
                >
                  {focusedAgent.paused ? (
                    <>
                      <Play className="h-3 w-3" aria-hidden="true" />
                      {t("cockpit.banner.resume")}
                    </>
                  ) : (
                    <>
                      <PauseCircle className="h-3 w-3" aria-hidden="true" />
                      {t("cockpit.capsule.pauseAgent")}
                    </>
                  )}
                </button>
              </div>
            ) : (
              <div className="flex items-center justify-between gap-2 rounded-xl border border-zinc-200/80 bg-zinc-50/80 px-2.5 py-2 dark:border-zinc-800 dark:bg-zinc-900/70">
                <div className="flex min-w-0 flex-1 items-center gap-2">
                  <AgentBrandIcon agentId={focusedAgent.agentId} size="sm" />
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-1.5">
                      <span className="truncate font-semibold">{focusedAgent.agentName}</span>
                      <span
                        className={`shrink-0 rounded-full px-1.5 py-0 text-[10px] font-medium ${
                          AGENT_STATUS_BADGE_CLASS[focusedAgent.status]
                        }`}
                      >
                        {agentStatusLabel(focusedAgent)}
                      </span>
                    </div>
                    {focusedAgent.activePoolName && (
                      <div className="truncate text-[10px] text-zinc-500 dark:text-zinc-400">
                        {t("cockpit.capsule.planLabel", {
                          plan: focusedAgent.activePoolName,
                        })}
                      </div>
                    )}
                  </div>
                </div>
                <button
                  type="button"
                  disabled={
                    busyKey ===
                    `${focusedAgent.paused ? "resume" : "pause"}:${focusedAgent.agentId}`
                  }
                  onClick={() =>
                    void runSnapshotAction(
                      `${focusedAgent.paused ? "resume" : "pause"}:${focusedAgent.agentId}`,
                      () =>
                        focusedAgent.paused
                          ? cockpitResumeAgent(focusedAgent.agentId)
                          : cockpitPauseAgent(focusedAgent.agentId),
                      focusedAgent.paused
                        ? t("cockpit.capsule.actionResumed", {
                            agent: focusedAgent.agentName,
                          })
                        : t("cockpit.capsule.actionPaused", {
                            agent: focusedAgent.agentName,
                          })
                    )
                  }
                  className={`inline-flex shrink-0 items-center gap-1 rounded-lg border px-2 py-1 text-[11px] font-medium transition-colors disabled:opacity-60 ${
                    focusedAgent.paused
                      ? "border-emerald-300 bg-emerald-50 text-emerald-700 hover:bg-emerald-100 dark:border-emerald-800 dark:bg-emerald-950/60 dark:text-emerald-300"
                      : "border-zinc-200 bg-white text-zinc-700 hover:bg-zinc-100 dark:border-zinc-700 dark:bg-zinc-800 dark:text-zinc-200 dark:hover:bg-zinc-700"
                  }`}
                >
                  {focusedAgent.paused ? (
                    <>
                      <Play className="h-3 w-3" aria-hidden="true" />
                      {t("cockpit.banner.resume")}
                    </>
                  ) : (
                    <>
                      <PauseCircle className="h-3 w-3" aria-hidden="true" />
                      {t("cockpit.capsule.pauseAgent")}
                    </>
                  )}
                </button>
              </div>
            ))}

          {/* Priority Alerts */}
          {visibleAlerts.length > 0 && (
            <div className="space-y-1.5">
              {visibleAlerts.slice(0, 2).map((alert) => {
                const text =
                  alert.kind === "recovery"
                    ? alert.recoveryReason === "window_elapsed"
                      ? t("cockpit.banner.alertRecoveryWindow", {
                          account: alert.previousAccountLabel || alert.accountLabel,
                          model: alert.modelId || "",
                        })
                      : t("cockpit.banner.alertRecovery", {
                          account: alert.previousAccountLabel || alert.accountLabel,
                          model: alert.modelId || "",
                        })
                    : alert.kind === "upstream_error"
                      ? t("cockpit.banner.alertUpstreamError", { account: alert.accountLabel })
                      : t("cockpit.banner.alertLowQuota", {
                          account: alert.accountLabel,
                          bucket: alert.bucketLabel ? ` [${alert.bucketLabel}]` : "",
                          quota: alert.quotaText,
                        });
                return (
                  <div
                    key={alert.id}
                    className="flex items-start justify-between gap-2 rounded-lg border border-amber-200 bg-amber-50 px-2.5 py-1.5 text-[11px] text-amber-900 dark:border-amber-900/50 dark:bg-amber-950/40 dark:text-amber-100"
                  >
                    <span className="flex min-w-0 items-start gap-1.5">
                      <AlertTriangle className="mt-0.5 h-3 w-3 shrink-0" aria-hidden="true" />
                      <span className="min-w-0 leading-snug">{text}</span>
                    </span>
                    <button
                      type="button"
                      aria-label={t("cockpit.banner.dismiss")}
                      disabled={busyKey === `dismiss:${alert.id}`}
                      onClick={() =>
                        void runSnapshotAction(`dismiss:${alert.id}`, () =>
                          cockpitDismissAlert(alert.id)
                        )
                      }
                      className="shrink-0 rounded p-0.5 hover:bg-amber-200/70 dark:hover:bg-amber-900/60"
                    >
                      <X className="h-3 w-3" aria-hidden="true" />
                    </button>
                  </div>
                );
              })}
            </div>
          )}

          {/* Active Manual Overrides (non-hero or ineffective overrides only; hero override lives inside the Hero Card) */}
          {standaloneOverrides.length > 0 && (
            <div className="space-y-1">
              {standaloneOverrides.map((ov) => {
                const key = `clear:${ov.poolId}:${ov.modelId}`;
                return (
                  <div
                    key={`${ov.poolId}:${ov.modelId}`}
                    className="flex items-center justify-between gap-2 rounded-lg border border-sky-200 bg-sky-50 px-2.5 py-1.5 text-[11px] text-sky-900 dark:border-sky-900/50 dark:bg-sky-950/40 dark:text-sky-100"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        <span className="shrink-0 rounded bg-sky-200/70 px-1 py-0 text-[10px] font-medium text-sky-900 dark:bg-sky-900/70 dark:text-sky-200">
                          {t("cockpit.capsule.tempPinnedBadge")}
                        </span>
                        <span className="truncate font-medium">
                          {formatModelDisplayName(ov.modelId)} → {ov.pinnedAccountLabel}
                        </span>
                      </div>
                      {ov.previousRecovered ? (
                        <div className="mt-0.5 truncate text-[10px] text-emerald-700 dark:text-emerald-300">
                          {t("cockpit.capsule.tempPinnedRecoveredHint", {
                            previous: ov.previousAccountLabel,
                          })}
                        </div>
                      ) : !ov.effective ? (
                        <div className="mt-0.5 truncate text-[10px] text-amber-700 dark:text-amber-300">
                          {t("cockpit.banner.overrideIneffective")}
                        </div>
                      ) : (
                        <div className="mt-0.5 truncate text-[10px] text-sky-700/90 dark:text-sky-300/80">
                          {t("cockpit.capsule.tempPinnedHint")}
                        </div>
                      )}
                    </div>
                    <button
                      type="button"
                      disabled={busyKey === key}
                      onClick={() =>
                        void runSnapshotAction(
                          key,
                          () =>
                            cockpitClearOverride({
                              poolId: ov.poolId,
                              modelId: ov.modelId,
                            }),
                          t("cockpit.capsule.actionRestoredDefault")
                        )
                      }
                      className="inline-flex shrink-0 items-center gap-1 rounded-md border border-sky-300 bg-white px-2 py-1 text-[11px] font-medium text-sky-800 hover:bg-sky-100 disabled:opacity-60 dark:border-sky-700 dark:bg-zinc-900 dark:text-sky-200"
                    >
                      <RotateCcw className="h-3 w-3" aria-hidden="true" />
                      {t("cockpit.capsule.restoreDefaultBtn")}
                    </button>
                  </div>
                );
              })}
            </div>
          )}

          {/* Zone 3C: Multi-Agent Overview ("All" mode) */}
          {effectiveFocus === "all" && connectedAgents.length > 0 && (
            <div className="space-y-1.5">
              {connectedAgents.map((agent) => {
                const actionKey = `${agent.paused ? "resume" : "pause"}:${agent.agentId}`;
                return (
                  <div
                    key={agent.agentId}
                    className="flex items-center justify-between gap-2 rounded-xl border border-zinc-200/80 bg-white p-2.5 transition-colors hover:border-zinc-300 dark:border-zinc-800 dark:bg-zinc-900 dark:hover:border-zinc-700"
                  >
                    <button
                      type="button"
                      onClick={() => handleSelectAgent(agent)}
                      className="flex min-w-0 flex-1 items-center gap-2 text-left"
                    >
                      <AgentBrandIcon agentId={agent.agentId} size="sm" />
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-1.5">
                          <span className="truncate font-semibold">{agent.agentName}</span>
                          <span
                            className={`shrink-0 rounded-full px-1.5 py-0 text-[10px] font-medium ${
                              AGENT_STATUS_BADGE_CLASS[agent.status]
                            }`}
                          >
                            {agentStatusLabel(agent)}
                          </span>
                        </div>
                        <div className="mt-0.5 flex items-center gap-1.5 text-[10px] text-zinc-500 dark:text-zinc-400">
                          {agent.activeToolId && (
                            <UpstreamMemberIcon toolId={agent.activeToolId} size="xs" />
                          )}
                          <span className="truncate">
                            {agent.activeAccountLabel ?? agent.activePoolName ?? "--"}
                            {agent.activeModelId
                              ? ` · ${formatModelDisplayName(agent.activeModelId)}`
                              : ""}
                          </span>
                        </div>
                      </div>
                    </button>

                    <div className="flex shrink-0 items-center gap-1.5">
                      <div className="flex flex-col items-end leading-tight">
                        {agent.activeQuotaText && (
                          <span
                            className={`font-mono text-[11px] font-semibold tabular-nums ${quotaTextColor(
                              agent.activeHasTotal ? agent.activeRemainingPercent : null
                            )}`}
                          >
                            {compactQuota(agent.activeQuotaText)}
                          </span>
                        )}
                        {agent.lastOutputTps != null && agent.lastOutputTps > 0 && (
                          <span className="inline-flex items-center gap-0.5 font-mono text-[10px] font-medium tabular-nums text-sky-600 dark:text-sky-400">
                            <Zap className="h-2.5 w-2.5 shrink-0" aria-hidden="true" />
                            {t("cockpit.capsule.tpsUnit", { tps: agent.lastOutputTps })}
                          </span>
                        )}
                      </div>
                      <button
                        type="button"
                        aria-label={
                          agent.paused
                            ? t("cockpit.banner.resume")
                            : t("cockpit.capsule.pauseAgent")
                        }
                        title={
                          agent.paused
                            ? t("cockpit.banner.resume")
                            : t("cockpit.capsule.pauseAgent")
                        }
                        disabled={busyKey === actionKey}
                        onClick={(e) => {
                          e.stopPropagation();
                          void runSnapshotAction(
                            actionKey,
                            () =>
                              agent.paused
                                ? cockpitResumeAgent(agent.agentId)
                                : cockpitPauseAgent(agent.agentId),
                            agent.paused
                              ? t("cockpit.capsule.actionResumed", { agent: agent.agentName })
                              : t("cockpit.capsule.actionPaused", { agent: agent.agentName })
                          );
                        }}
                        className={`flex h-6 w-6 items-center justify-center rounded-md border transition-colors ${
                          agent.paused
                            ? "border-emerald-300 bg-emerald-50 text-emerald-700 hover:bg-emerald-100 dark:border-emerald-800 dark:bg-emerald-950/60 dark:text-emerald-300"
                            : "border-zinc-200 bg-zinc-50 text-zinc-600 hover:bg-zinc-100 dark:border-zinc-700 dark:bg-zinc-800 dark:text-zinc-300 dark:hover:bg-zinc-700"
                        }`}
                      >
                        {agent.paused ? (
                          <Play className="h-3 w-3" aria-hidden="true" />
                        ) : (
                          <PauseCircle className="h-3 w-3" aria-hidden="true" />
                        )}
                      </button>
                    </div>
                  </div>
                );
              })}
            </div>
          )}

          {/* Zone 3D: Single-Agent Hero Route Card + Scoped Accounts */}
          {focusedAgent && (
            <>
              <div className="space-y-2 rounded-xl border border-zinc-200/80 bg-white p-3 dark:border-zinc-800 dark:bg-zinc-900">
                <div className="flex items-center justify-between gap-2 text-[10px] font-medium uppercase tracking-wide text-zinc-500 dark:text-zinc-400">
                  <span className="shrink-0 whitespace-nowrap">
                    {t("cockpit.capsule.currentRouteTitle")}
                  </span>
                  {(() => {
                    const rawModel = heroBottleneck?.modelId ?? focusedAgent.activeModelId;
                    if (!rawModel) return null;
                    return (
                      <span
                        title={rawModel}
                        className="min-w-0 truncate rounded bg-zinc-100 px-1.5 py-0.5 font-mono text-[10px] normal-case text-zinc-700 dark:bg-zinc-800 dark:text-zinc-300"
                      >
                        {formatModelDisplayName(rawModel)}
                      </span>
                    );
                  })()}
                </div>

                {heroBottleneck ? (
                  <>
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex min-w-0 flex-1 items-center gap-2">
                        <UpstreamMemberIcon toolId={heroBottleneck.toolId} size="sm" />
                        <div className="min-w-0 flex-1">
                          <div className="flex items-center gap-1.5">
                            <span className="truncate font-semibold">
                              {heroBottleneck.accountLabel}
                            </span>
                            {heroOverride && (
                              <span className="shrink-0 rounded-full bg-sky-100 px-1.5 py-0 text-[10px] font-medium text-sky-700 dark:bg-sky-950/70 dark:text-sky-300">
                                {t("cockpit.capsule.tempPinnedBadge")}
                              </span>
                            )}
                          </div>
                          {heroBottleneck.bucketLabel && (
                            <div className="truncate text-[10px] text-zinc-500 dark:text-zinc-400">
                              {heroBottleneck.bucketLabel}
                            </div>
                          )}
                        </div>
                      </div>
                      {(() => {
                        const parts = splitQuotaParts(heroBottleneck.quotaText);
                        return (
                          <div className="shrink-0 text-right">
                            <div
                              className={`font-mono text-lg font-bold leading-none tracking-tight tabular-nums ${quotaTextColor(
                                heroBottleneck.hasTotal ? heroBottleneck.remainingPercent : null
                              )}`}
                            >
                              {parts.primary}
                            </div>
                            {parts.secondary && (
                              <div className="mt-0.5 font-mono text-[10px] leading-none tabular-nums text-zinc-400 dark:text-zinc-500">
                                {parts.secondary}
                              </div>
                            )}
                          </div>
                        );
                      })()}
                    </div>

                    {heroBottleneck.hasTotal && heroBottleneck.remainingPercent !== null && (
                      <div
                        role="progressbar"
                        aria-valuenow={Math.max(0, Math.min(100, heroBottleneck.remainingPercent!))}
                        aria-valuemin={0}
                        aria-valuemax={100}
                        className="h-1.5 w-full overflow-hidden rounded-full bg-zinc-200 dark:bg-zinc-800"
                      >
                        <div
                          className={`h-full rounded-full ${progressBarColor(
                            Math.max(0, Math.min(100, heroBottleneck.remainingPercent!))
                          )}`}
                          style={{
                            width: `${Math.max(0, Math.min(100, heroBottleneck.remainingPercent!))}%`,
                          }}
                        />
                      </div>
                    )}

                    {(() => {
                      const heroTps =
                        focusedAgent.lastOutputTps != null && focusedAgent.lastOutputTps > 0
                          ? focusedAgent.lastOutputTps
                          : null;
                      const heroTtftSec = formatTtftSec(focusedAgent.lastTtftMs);
                      return (
                        <div className="flex items-center justify-between gap-2 rounded-lg bg-zinc-50 px-2.5 py-1.5 text-[11px] dark:bg-zinc-800/70">
                          <span className="inline-flex items-center gap-1 text-zinc-600 dark:text-zinc-300">
                            <Zap className="h-3 w-3 shrink-0 text-sky-500" aria-hidden="true" />
                            {t("cockpit.capsule.speedLabel")}
                          </span>
                          <span className="font-mono tabular-nums">
                            {heroTps !== null ? (
                              <>
                                <span className="font-semibold text-sky-700 dark:text-sky-300">
                                  {t("cockpit.capsule.tpsUnit", { tps: heroTps })}
                                </span>
                                {heroTtftSec && (
                                  <span className="text-zinc-500 dark:text-zinc-400">
                                    {" · "}
                                    {t("cockpit.capsule.ttftLabel", { sec: heroTtftSec })}
                                  </span>
                                )}
                              </>
                            ) : (
                              <span className="text-zinc-400 dark:text-zinc-500">
                                {t("cockpit.capsule.speedEmpty")}
                              </span>
                            )}
                          </span>
                        </div>
                      );
                    })()}

                    {heroOverride && (
                      <div
                        className={`flex items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-[10px] ${
                          heroOverride.previousRecovered
                            ? "bg-emerald-50 text-emerald-800 dark:bg-emerald-950/50 dark:text-emerald-200"
                            : "bg-sky-50 text-sky-800 dark:bg-sky-950/50 dark:text-sky-200"
                        }`}
                      >
                        <span className="min-w-0 leading-snug">
                          {heroOverride.previousRecovered
                            ? t("cockpit.capsule.tempPinnedRecoveredHint", {
                                previous: heroOverride.previousAccountLabel,
                              })
                            : t("cockpit.capsule.tempPinnedHint")}
                        </span>
                        <button
                          type="button"
                          disabled={
                            busyKey ===
                            `clear:${heroOverride.poolId}:${heroOverride.modelId}`
                          }
                          onClick={() =>
                            void runSnapshotAction(
                              `clear:${heroOverride.poolId}:${heroOverride.modelId}`,
                              () =>
                                cockpitClearOverride({
                                  poolId: heroOverride.poolId,
                                  modelId: heroOverride.modelId,
                                }),
                              t("cockpit.capsule.actionRestoredDefault")
                            )
                          }
                          className="inline-flex shrink-0 items-center gap-1 rounded-md border border-current/25 bg-white/80 px-1.5 py-0.5 text-[10px] font-medium hover:bg-white disabled:opacity-60 dark:bg-zinc-900/80 dark:hover:bg-zinc-900"
                        >
                          <RotateCcw className="h-2.5 w-2.5" aria-hidden="true" />
                          {t("cockpit.capsule.restoreDefaultBtn")}
                        </button>
                      </div>
                    )}

                    {heroBottleneck.consecutiveFailures > 0 && (
                      <div className="text-[10px] font-medium text-rose-600 dark:text-rose-400">
                        {t("cockpit.capsule.failuresCount", {
                          count: heroBottleneck.consecutiveFailures,
                        })}
                      </div>
                    )}

                    {(fetchedShort || resetShort) && (
                      <div className="flex flex-wrap items-center gap-x-2.5 gap-y-0.5 text-[10px] tabular-nums text-zinc-500 dark:text-zinc-400">
                        {fetchedShort && (
                          <span>{t("cockpit.banner.fetchedAt", { time: fetchedShort })}</span>
                        )}
                        {resetShort && (
                          <span>{t("cockpit.banner.resetAt", { time: resetShort })}</span>
                        )}
                      </div>
                    )}

                    {heroBottleneck.poolId &&
                      heroBottleneck.modelId &&
                      heroBottleneck.sameModelAlternatives.length > 0 && (
                        <div className="space-y-1 border-t border-zinc-200/70 pt-2 dark:border-zinc-800">
                          <div className="text-[10px] text-zinc-500 dark:text-zinc-400">
                            {t("cockpit.capsule.alternativesTitle")}
                          </div>
                          <div className="flex flex-wrap gap-1.5">
                            {heroBottleneck.sameModelAlternatives.map((alt) => {
                              const key = `switch:${heroBottleneck.poolId}:${heroBottleneck.modelId}:${alt.accountId}`;
                              return (
                                <button
                                  key={alt.accountId}
                                  type="button"
                                  disabled={busyKey === key}
                                  onClick={() =>
                                    void runSnapshotAction(
                                      key,
                                      () =>
                                        cockpitQuickSwitch({
                                          poolId: heroBottleneck.poolId!,
                                          modelId: heroBottleneck.modelId!,
                                          targetAccountId: alt.accountId,
                                          previousAccountId: heroBottleneck.accountId,
                                        }),
                                      t("cockpit.capsule.actionSwitched", {
                                        account: alt.label,
                                      })
                                    )
                                  }
                                  className="inline-flex items-center gap-1.5 rounded-lg border border-zinc-200 bg-zinc-50 px-2 py-1 text-[11px] font-medium text-zinc-800 transition-colors hover:border-zinc-300 hover:bg-zinc-100 disabled:opacity-60 dark:border-zinc-700 dark:bg-zinc-800 dark:text-zinc-100 dark:hover:border-zinc-600 dark:hover:bg-zinc-700"
                                >
                                  <UpstreamMemberIcon toolId={alt.toolId} size="xs" />
                                  <span>{alt.label}</span>
                                  <span
                                    className={`font-mono text-[10px] font-semibold tabular-nums ${quotaTextColor(
                                      alt.hasTotal ? alt.remainingPercent : null
                                    )}`}
                                  >
                                    {compactQuota(alt.quotaText) ?? alt.quotaText}
                                  </span>
                                </button>
                              );
                            })}
                          </div>
                        </div>
                      )}
                  </>
                ) : focusedAgent.activeAccountLabel ? (
                  <div className="space-y-2">
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex min-w-0 items-center gap-2">
                        {focusedAgent.activeToolId && (
                          <UpstreamMemberIcon toolId={focusedAgent.activeToolId} size="sm" />
                        )}
                        <span className="truncate font-semibold">
                          {focusedAgent.activeAccountLabel}
                        </span>
                      </div>
                      <span className="shrink-0 font-mono text-sm font-semibold">
                        {focusedAgent.activeQuotaText ?? "--"}
                      </span>
                    </div>
                    {(() => {
                      const heroTps =
                        focusedAgent.lastOutputTps != null && focusedAgent.lastOutputTps > 0
                          ? focusedAgent.lastOutputTps
                          : null;
                      const heroTtftSec = formatTtftSec(focusedAgent.lastTtftMs);
                      return (
                        <div className="flex items-center justify-between gap-2 rounded-lg bg-zinc-50 px-2.5 py-1.5 text-[11px] dark:bg-zinc-800/70">
                          <span className="inline-flex items-center gap-1 text-zinc-600 dark:text-zinc-300">
                            <Zap className="h-3 w-3 shrink-0 text-sky-500" aria-hidden="true" />
                            {t("cockpit.capsule.speedLabel")}
                          </span>
                          <span className="font-mono tabular-nums">
                            {heroTps !== null ? (
                              <>
                                <span className="font-semibold text-sky-700 dark:text-sky-300">
                                  {t("cockpit.capsule.tpsUnit", { tps: heroTps })}
                                </span>
                                {heroTtftSec && (
                                  <span className="text-zinc-500 dark:text-zinc-400">
                                    {" · "}
                                    {t("cockpit.capsule.ttftLabel", { sec: heroTtftSec })}
                                  </span>
                                )}
                              </>
                            ) : (
                              <span className="text-zinc-400 dark:text-zinc-500">
                                {t("cockpit.capsule.speedEmpty")}
                              </span>
                            )}
                          </span>
                        </div>
                      );
                    })()}
                  </div>
                ) : (
                  <div className="text-[11px] text-zinc-500 dark:text-zinc-400">
                    {t("cockpit.capsule.noBottleneck")}
                  </div>
                )}
              </div>

              {/* Scoped Plan Accounts */}
              {scopedAccounts.length > 0 && (
                <div className="space-y-1">
                  <div className="text-[10px] font-medium uppercase tracking-wide text-zinc-500 dark:text-zinc-400">
                    {t("cockpit.capsule.planAccountsTitle")}
                  </div>
                  <div className="space-y-1">
                    {displayedScopedAccounts.map((acc) => {
                      const showBar = acc.hasTotal && acc.remainingPercent !== null;
                      const pct = showBar
                        ? Math.max(0, Math.min(100, acc.remainingPercent!))
                        : 0;
                      return (
                        <div
                          key={acc.accountId}
                          className="rounded-lg border border-zinc-200/70 bg-white px-2.5 py-1.5 dark:border-zinc-800 dark:bg-zinc-900"
                        >
                          <div className="flex items-center justify-between gap-2">
                            <div className="flex min-w-0 items-center gap-1.5">
                              <UpstreamMemberIcon toolId={acc.toolId} size="xs" />
                              <span className="truncate font-medium">{acc.label}</span>
                            </div>
                            <div className="flex shrink-0 items-center gap-1.5">
                              {acc.claimStatus === "available" && (
                                <button
                                  type="button"
                                  onClick={() => void handleOpenMain({ nav: "accounts" })}
                                  className="inline-flex items-center gap-0.5 rounded-full bg-amber-100 px-1.5 py-0.5 text-[10px] font-medium text-amber-800 hover:bg-amber-200 dark:bg-amber-900/50 dark:text-amber-200 dark:hover:bg-amber-900"
                                >
                                  <Sparkles className="h-2.5 w-2.5" aria-hidden="true" />
                                  {t("cockpit.capsule.claimable")}
                                </button>
                              )}
                              <span
                                className={`font-mono text-[11px] font-medium tabular-nums ${quotaTextColor(
                                  acc.hasTotal ? acc.remainingPercent : null
                                )}`}
                              >
                                {compactQuota(acc.quotaText) ?? acc.quotaText}
                              </span>
                            </div>
                          </div>
                          {showBar && (
                            <div
                              role="progressbar"
                              aria-valuenow={pct}
                              aria-valuemin={0}
                              aria-valuemax={100}
                              className="mt-1 h-1 w-full overflow-hidden rounded-full bg-zinc-200 dark:bg-zinc-800"
                            >
                              <div
                                className={`h-full rounded-full ${progressBarColor(pct)}`}
                                style={{ width: `${pct}%` }}
                              />
                            </div>
                          )}
                        </div>
                      );
                    })}
                  </div>
                  {hiddenAccountCount > 0 && (
                    <button
                      type="button"
                      onClick={() => setShowAllAccounts((prev) => !prev)}
                      className="flex w-full items-center justify-center gap-1 rounded-lg py-1 text-[11px] font-medium text-zinc-500 hover:bg-zinc-100 hover:text-zinc-800 dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
                    >
                      {showAllAccounts ? (
                        <>
                          <ChevronUp className="h-3 w-3" aria-hidden="true" />
                          {t("cockpit.capsule.showLessAccounts")}
                        </>
                      ) : (
                        <>
                          <ChevronDown className="h-3 w-3" aria-hidden="true" />
                          {t("cockpit.capsule.showMoreAccounts", {
                            count: hiddenAccountCount,
                          })}
                        </>
                      )}
                    </button>
                  )}
                </div>
              )}
            </>
          )}
        </div>
      </div>
    </div>
  );
}
