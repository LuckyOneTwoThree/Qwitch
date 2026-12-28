import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ExternalLink,
  Eye,
  EyeOff,
  PanelLeftClose,
  PanelRightClose,
  PauseCircle,
  Pin,
  PinOff,
  Play,
  PlugZap,
  Power,
  RotateCcw,
  Sparkles,
  X,
  Zap,
} from "lucide-react";
import { formatTime, useI18n } from "../i18n";
import { localizeBackendError } from "../i18n/backendErrors";
import { getToolBrandMeta, getToolDisplayOrder } from "../domain/toolRegistry";
import {
  isCockpitTipDismissed,
  setCockpitTipDismissed,
} from "../components/onboarding/quickstartState";
import { AgentBrandIcon, UpstreamMemberIcon } from "../components/AgentBrandIcon";
import {
  capsuleOpenMainTarget,
  capsuleSetExcludeCapture,
  capsuleSetMode,
  capsuleSetPinned,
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
    "bg-brand-100 text-brand-800 dark:bg-brand-950/70 dark:text-brand-300",
  active: "bg-brand-50 text-brand-700 dark:bg-brand-950/50 dark:text-brand-300",
  paused: "bg-rose-100 text-rose-800 dark:bg-rose-950/70 dark:text-rose-300",
  drifted: "bg-amber-100 text-amber-800 dark:bg-amber-950/70 dark:text-amber-300",
  idle: "bg-zinc-100 text-zinc-600 dark:bg-zinc-800 dark:text-zinc-400",
};

function isAgentLive(agent: ConnectedAgentSummary): boolean {
  return (
    agent.inFlightCount > 0 ||
    agent.paused ||
    agent.status === "active" ||
    Boolean(agent.clientRunning)
  );
}

function formatShortTime(iso?: string | null): string | null {
  if (!iso) return null;
  return formatTime(iso, { hour: "2-digit", minute: "2-digit" }) || null;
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

function quotaBadgeText(text?: string | null): string {
  if (!text) return "";
  const localized = localizeBackendError(text);
  if (localized !== text) return localized;
  return compactQuota(text) ?? text;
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

export type CapsuleWindowRole = "combined" | "handle" | "drawer";

export interface CapsuleWindowProps {
  initialSnapshot?: CockpitSnapshot | null;
  initialMode?: CapsuleMode;
  windowRole?: CapsuleWindowRole;
  initialDockSide?: "left" | "right";
  initialExcludeCapture?: boolean;
  initialPinned?: boolean;
  nativeAnim?: boolean;
  previewMode?: boolean;
  showFirstUseTip?: boolean;
  onModeChange?: (mode: CapsuleMode) => void;
  onOpenMainPreview?: (target?: { nav?: string; agentId?: string }) => void;
}

export function CapsuleWindow({
  initialSnapshot,
  initialMode = "docked_right",
  windowRole = "combined",
  initialDockSide,
  initialExcludeCapture = false,
  initialPinned = false,
  nativeAnim = false,
  previewMode = false,
  showFirstUseTip,
  onModeChange,
  onOpenMainPreview,
}: CapsuleWindowProps) {
  const { t } = useI18n();
  const useNativeDrawerAnim = windowRole === "drawer" && nativeAnim;
  const resolvedInitialSide: "left" | "right" =
    initialDockSide ?? (initialMode === "docked_left" ? "left" : "right");
  const [snapshot, setSnapshot] = useState<CockpitSnapshot | null>(initialSnapshot ?? null);
  const [mode, setMode] = useState<CapsuleMode>(
    windowRole === "handle"
      ? resolvedInitialSide === "left"
        ? "docked_left"
        : "docked_right"
      : windowRole === "drawer"
        ? "expanded"
        : initialMode
  );
  const [dockSide, setDockSide] = useState<"left" | "right">(resolvedInitialSide);
  const [isTransitioning, setIsTransitioning] = useState(false);
  const [drawerRevealed, setDrawerRevealed] = useState(
    windowRole === "drawer" ? nativeAnim : initialMode === "expanded"
  );
  // 区分「抽屉窗口真实可见」与初始占位 mode="expanded"，防止隐藏预热窗触发自动同步、Escape 拦截与常驻脉冲动画。
  const [isDrawerVisible, setIsDrawerVisible] = useState(
    windowRole === "drawer" ? previewMode || initialPinned : initialMode === "expanded"
  );
  const [excludeCapture, setExcludeCapture] = useState<boolean>(initialExcludeCapture);
  const [pinned, setPinned] = useState<boolean>(initialPinned);
  const [busyKeys, setBusyKeys] = useState<Set<string>>(() => new Set());
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [feedbackMsg, setFeedbackMsg] = useState<string | null>(null);
  const [explicitFocus, setExplicitFocus] = useState<string | null>(null);
  const [showAllAccounts, setShowAllAccounts] = useState(false);
  const [showOfflineAgents, setShowOfflineAgents] = useState(false);
  const [isDraggingHandle, setIsDraggingHandle] = useState(false);
  const [tipDismissed, setTipDismissed] = useState(() =>
    showFirstUseTip !== undefined ? !showFirstUseTip : isCockpitTipDismissed()
  );
  const [contextRetryTick, setContextRetryTick] = useState(0);

  const dockSideRef = useRef<"left" | "right">(resolvedInitialSide);
  const onModeChangeRef = useRef(onModeChange);
  const dragStartRef = useRef<{ x: number; y: number } | null>(null);
  const headerDragStartRef = useRef<{ x: number; y: number } | null>(null);
  const dragResetTimerRef = useRef<number | null>(null);
  const contextRetryCountRef = useRef(0);
  const contextRetryTimerRef = useRef<number | null>(null);
  const feedbackTimerRef = useRef<number | null>(null);
  const closeTimerRef = useRef<number | null>(null);
  const rafRef = useRef<number | null>(null);
  const rafInnerRef = useRef<number | null>(null);
  const lastSyncedContextRef = useRef<string | null>(null);
  const lastSnapshotAtRef = useRef<number>(0);
  const snapshotInFlightRef = useRef<boolean>(false);
  const isDrawerVisibleRef = useRef(isDrawerVisible);
  isDrawerVisibleRef.current = isDrawerVisible;
  const drawerDirtyRef = useRef(false);
  const refreshSnapshotNowRef = useRef<(() => void) | null>(null);
  const selectPlanSeqRef = useRef<number>(0);
  const captureSeqRef = useRef<number>(0);
  const pinSeqRef = useRef<number>(0);
  const isClosingRef = useRef<boolean>(false);
  const surfaceRef = useRef<HTMLDivElement | null>(null);
  const bodyScrollRef = useRef<HTMLDivElement | null>(null);
  const bodyContentRef = useRef<HTMLDivElement | null>(null);
  const lastSentHeightRef = useRef<number>(0);
  const openAnimReadyRef = useRef<boolean>(false);
  const isTauri =
    !previewMode && typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

  useEffect(() => {
    onModeChangeRef.current = onModeChange;
  }, [onModeChange]);

  useEffect(() => {
    return () => {
      if (feedbackTimerRef.current !== null) {
        window.clearTimeout(feedbackTimerRef.current);
        feedbackTimerRef.current = null;
      }
      if (closeTimerRef.current !== null) {
        window.clearTimeout(closeTimerRef.current);
        closeTimerRef.current = null;
      }
      if (rafRef.current !== null) {
        window.cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
      }
      if (rafInnerRef.current !== null) {
        window.cancelAnimationFrame(rafInnerRef.current);
        rafInnerRef.current = null;
      }
      if (dragResetTimerRef.current !== null) {
        window.clearTimeout(dragResetTimerRef.current);
        dragResetTimerRef.current = null;
      }
      if (contextRetryTimerRef.current !== null) {
        window.clearTimeout(contextRetryTimerRef.current);
        contextRetryTimerRef.current = null;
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
    setPinned(initialPinned);
  }, [initialPinned]);

  // 抽屉窗被后端以固定置顶态直接显示时（冷启动 / 关闭胶囊后重开），Rust 侧提前
  // emit 的 `capsule://mode` 可能早于前端监听注册而丢失：用 initialPinned 兜底
  // 同步揭示与可见状态，避免 Windows/Linux 停在 closed 类（透明且不可点击）。
  useEffect(() => {
    if (windowRole !== "drawer" || !initialPinned) return;
    setIsDrawerVisible(true);
    setDrawerRevealed(true);
  }, [initialPinned, windowRole]);

  const applySnapshot = useCallback((next: CockpitSnapshot | null) => {
    if (next) lastSnapshotAtRef.current = Date.now();
    setSnapshot(next);
  }, []);

  useEffect(() => {
    if (initialSnapshot !== undefined) {
      applySnapshot(initialSnapshot);
      return;
    }
    if (!isTauri) {
      void cockpitGetSnapshot()
        .then((snap) => applySnapshot(snap))
        .catch(() => {});
      return;
    }

    let disposed = false;
    let refreshTimer: number | null = null;
    const refreshNow = () => {
      if (disposed) return;
      void cockpitGetSnapshot()
        .then((snap) => {
          if (!disposed) applySnapshot(snap);
        })
        .catch(() => {});
    };
    refreshSnapshotNowRef.current = refreshNow;
    const scheduleRefresh = () => {
      if (disposed) return;
      // 隐藏的预热抽屉不后台拉全量快照，只打脏标记，等真正展开时再刷新。
      if (!isDrawerVisibleRef.current) {
        drawerDirtyRef.current = true;
        return;
      }
      if (refreshTimer !== null) window.clearTimeout(refreshTimer);
      refreshTimer = window.setTimeout(() => {
        refreshTimer = null;
        refreshNow();
      }, 200);
    };

    void cockpitGetSnapshot()
      .then((snap) => {
        if (!disposed) applySnapshot(snap);
      })
      .catch((err) => {
        if (!disposed) setErrorMsg(localizeBackendError(String(err)));
      });

    let unlistenSnap: (() => void) | undefined;
    let unlistenAlert: (() => void) | undefined;
    let unlistenMode: (() => void) | undefined;
    let unlistenClosing: (() => void) | undefined;
    let unlistenWorkspace: (() => void) | undefined;
    let unlistenAccount: (() => void) | undefined;

    const refreshSnapshotIfStale = () => {
      if (
        disposed ||
        snapshotInFlightRef.current ||
        Date.now() - lastSnapshotAtRef.current <= 2000
      ) {
        return;
      }
      snapshotInFlightRef.current = true;
      lastSnapshotAtRef.current = Date.now();
      void cockpitGetSnapshot()
        .then((snap) => {
          if (!disposed) applySnapshot(snap);
        })
        .catch(() => {})
        .finally(() => {
          snapshotInFlightRef.current = false;
        });
    };

    void listen<CockpitSnapshot>("cockpit://snapshot", (event) => {
      if (!disposed) applySnapshot(event.payload);
    })
      .then((fn) => {
        if (disposed) fn();
        else unlistenSnap = fn;
      })
      .catch(() => {});

    if (windowRole !== "handle") {
      void listen<CockpitAlertDto>("cockpit://alert", (event) => {
        if (disposed) return;
        setSnapshot((prev) => {
          if (!prev) return prev;
          const deduped = prev.activeAlerts.filter((a) => a.dedupKey !== event.payload.dedupKey);
          return { ...prev, activeAlerts: [event.payload, ...deduped].slice(0, 10) };
        });
      })
        .then((fn) => {
          if (disposed) fn();
          else unlistenAlert = fn;
        })
        .catch(() => {});
    }

    void listen<CapsuleMode>("capsule://mode", (event) => {
      if (disposed) return;
      dragStartRef.current = null;
      isClosingRef.current = false;
      setIsDraggingHandle(false);
      if (dragResetTimerRef.current !== null) {
        window.clearTimeout(dragResetTimerRef.current);
        dragResetTimerRef.current = null;
      }
      if (closeTimerRef.current !== null) {
        window.clearTimeout(closeTimerRef.current);
        closeTimerRef.current = null;
      }
      if (rafRef.current !== null) {
        window.cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
      }
      if (rafInnerRef.current !== null) {
        window.cancelAnimationFrame(rafInnerRef.current);
        rafInnerRef.current = null;
      }
      const next = event.payload;
      if (next === "docked_left") {
        dockSideRef.current = "left";
        setDockSide("left");
      } else if (next === "docked_right") {
        dockSideRef.current = "right";
        setDockSide("right");
      }
      onModeChangeRef.current?.(next);

      if (windowRole === "handle") {
        if (next === "docked_left" || next === "docked_right") {
          setMode(next);
        }
        setIsTransitioning(false);
        return;
      }

      setMode(next);
      if (next === "expanded") {
        setIsDrawerVisible(true);
        setIsTransitioning(false);
        if (useNativeDrawerAnim) {
          refreshSnapshotIfStale();
          return;
        }
        setDrawerRevealed(false);
        if (windowRole === "drawer") {
          refreshSnapshotIfStale();
          // 预尺寸抽屉窗无需等待视口 Resize，双 rAF 直接以 GPU 合成层 120fps 滑入。
          rafRef.current = window.requestAnimationFrame(() => {
            rafRef.current = null;
            rafInnerRef.current = window.requestAnimationFrame(() => {
              rafInnerRef.current = null;
              if (!disposed) setDrawerRevealed(true);
            });
          });
        } else {
          let waited = 0;
          const waitViewportAndReveal = () => {
            if (disposed) return;
            if (window.innerWidth < 300 && waited < 8) {
              waited += 1;
              rafRef.current = window.requestAnimationFrame(waitViewportAndReveal);
              return;
            }
            rafRef.current = window.requestAnimationFrame(() => {
              rafRef.current = null;
              rafInnerRef.current = window.requestAnimationFrame(() => {
                rafInnerRef.current = null;
                if (!disposed) setDrawerRevealed(true);
              });
            });
          };
          rafRef.current = window.requestAnimationFrame(waitViewportAndReveal);
        }
      } else {
        setIsDrawerVisible(false);
        if (useNativeDrawerAnim) {
          setIsTransitioning(false);
          return;
        }
        setDrawerRevealed(false);
        if (windowRole === "drawer") {
          setIsTransitioning(false);
        } else {
          rafRef.current = window.requestAnimationFrame(() => {
            rafRef.current = null;
            if (!disposed) setIsTransitioning(false);
          });
        }
      }
    })
      .then((fn) => {
        if (disposed) fn();
        else unlistenMode = fn;
      })
      .catch(() => {});

    if (windowRole === "drawer" && !nativeAnim) {
      void listen("capsule://drawer-closing", () => {
        if (disposed) return;
        if (closeTimerRef.current !== null) {
          window.clearTimeout(closeTimerRef.current);
          closeTimerRef.current = null;
        }
        if (rafRef.current !== null) {
          window.cancelAnimationFrame(rafRef.current);
          rafRef.current = null;
        }
        if (rafInnerRef.current !== null) {
          window.cancelAnimationFrame(rafInnerRef.current);
          rafInnerRef.current = null;
        }
        setIsDrawerVisible(false);
        setDrawerRevealed(false);
      })
        .then((fn) => {
          if (disposed) fn();
          else unlistenClosing = fn;
        })
        .catch(() => {});
    }

    if (windowRole !== "handle") {
      void listen("qwitch://pool-workspace-updated", scheduleRefresh)
        .then((fn) => {
          if (disposed) fn();
          else unlistenWorkspace = fn;
        })
        .catch(() => {});

      void listen("qwitch://account-updated", scheduleRefresh)
        .then((fn) => {
          if (disposed) fn();
          else unlistenAccount = fn;
        })
        .catch(() => {});
    }

    return () => {
      disposed = true;
      if (refreshSnapshotNowRef.current === refreshNow) {
        refreshSnapshotNowRef.current = null;
      }
      if (refreshTimer !== null) window.clearTimeout(refreshTimer);
      unlistenSnap?.();
      unlistenAlert?.();
      unlistenMode?.();
      unlistenClosing?.();
      unlistenWorkspace?.();
      unlistenAccount?.();
    };
  }, [applySnapshot, initialSnapshot, isTauri, nativeAnim, useNativeDrawerAnim, windowRole]);

  useEffect(() => {
    if (!isDrawerVisible || !drawerDirtyRef.current) return;
    drawerDirtyRef.current = false;
    refreshSnapshotNowRef.current?.();
  }, [isDrawerVisible]);

  const applyMode = useCallback(
    async (nextMode: CapsuleMode, expandedHeight?: number) => {
      dragStartRef.current = null;
      if (!isTauri) {
        if (nextMode === "docked_left") {
          dockSideRef.current = "left";
          setDockSide("left");
        } else if (nextMode === "docked_right") {
          dockSideRef.current = "right";
          setDockSide("right");
        }
        if (windowRole === "drawer") {
          setDrawerRevealed(nextMode === "expanded");
          setIsDrawerVisible(nextMode === "expanded");
        } else if (windowRole === "handle") {
          if (nextMode === "docked_left" || nextMode === "docked_right") {
            setMode(nextMode);
          }
        } else {
          setMode(nextMode);
          setDrawerRevealed(nextMode === "expanded");
          setIsDrawerVisible(nextMode === "expanded");
        }
        setIsTransitioning(false);
        onModeChange?.(nextMode);
        return;
      }
      if (windowRole === "handle") {
        // 双窗口预热架构下把手窗无需先隐身，直接通知后端切换显示抽屉。
        try {
          await capsuleSetMode(nextMode, expandedHeight);
        } catch (err) {
          setErrorMsg(localizeBackendError(String(err)));
        }
        return;
      }
      if (windowRole === "drawer") {
        if (!useNativeDrawerAnim) setDrawerRevealed(false);
        setIsDrawerVisible(false);
        try {
          await capsuleSetMode(nextMode, expandedHeight);
        } catch (err) {
          isClosingRef.current = false;
          setErrorMsg(localizeBackendError(String(err)));
        }
        return;
      }
      setIsTransitioning(true);
      setDrawerRevealed(false);
      setIsDrawerVisible(nextMode === "expanded");
      try {
        await capsuleSetMode(nextMode, expandedHeight);
      } catch (err) {
        setIsTransitioning(false);
        setErrorMsg(localizeBackendError(String(err)));
      }
    },
    [isTauri, onModeChange, useNativeDrawerAnim, windowRole]
  );

  const collapseToEdge = useCallback(() => {
    const target: CapsuleMode =
      dockSideRef.current === "left" ? "docked_left" : "docked_right";
    if (useNativeDrawerAnim && isTauri) {
      if (isClosingRef.current) return Promise.resolve();
      isClosingRef.current = true;
      return applyMode(target);
    }
    if (windowRole === "drawer" && isTauri) {
      if (closeTimerRef.current !== null) {
        window.clearTimeout(closeTimerRef.current);
        closeTimerRef.current = null;
      }
      if (rafRef.current !== null) {
        window.cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
      }
      if (rafInnerRef.current !== null) {
        window.cancelAnimationFrame(rafInnerRef.current);
        rafInnerRef.current = null;
      }
      setIsDrawerVisible(false);
      setDrawerRevealed(false);
      closeTimerRef.current = window.setTimeout(() => {
        closeTimerRef.current = null;
        void capsuleSetMode(target).catch((err) => {
          setErrorMsg(localizeBackendError(String(err)));
        });
      }, 170);
      return Promise.resolve();
    }
    return applyMode(target);
  }, [applyMode, isTauri, useNativeDrawerAnim, windowRole]);

  useEffect(() => {
    if (!isDrawerVisible || pinned) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        void collapseToEdge();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [collapseToEdge, isDrawerVisible, pinned]);

  const connectedAgents = useMemo(
    () => snapshot?.connectedAgents ?? [],
    [snapshot?.connectedAgents]
  );
  const liveAgents = useMemo(() => connectedAgents.filter(isAgentLive), [connectedAgents]);
  const offlineAgents = useMemo(
    () => connectedAgents.filter((a) => !isAgentLive(a)),
    [connectedAgents]
  );
  const gatewayRunning = snapshot?.gatewayRunning ?? true;
  const gatewayPort = snapshot?.gatewayPort ?? 8187;

  // 默认聚焦策略：全部未启动/待命时落 "all"；仅 1 个运行中时直达该端；多个运行中时若唯一在飞则聚焦它，否则落 "all"。
  const effectiveFocus = useMemo(() => {
    if (connectedAgents.length === 0) return "none";
    if (
      explicitFocus &&
      (explicitFocus === "all" || connectedAgents.some((a) => a.agentId === explicitFocus))
    ) {
      return explicitFocus;
    }
    if (connectedAgents.length === 1) return connectedAgents[0].agentId;
    if (liveAgents.length === 0) return "all";
    if (liveAgents.length === 1) return liveAgents[0].agentId;
    const inFlightAgents = liveAgents.filter((a) => a.inFlightCount > 0);
    if (inFlightAgents.length === 1) return inFlightAgents[0].agentId;
    return "all";
  }, [connectedAgents, explicitFocus, liveAgents]);

  const focusedAgent = useMemo(
    () =>
      effectiveFocus !== "all" && effectiveFocus !== "none"
        ? (connectedAgents.find((a) => a.agentId === effectiveFocus) ?? null)
        : null,
    [connectedAgents, effectiveFocus]
  );

  // 顶栏芯片只展示运行中/活跃 Agent（若用户从总览点进了某个未启动 Agent，则临时补入以便切回「全部」）。
  const railAgents = useMemo(() => {
    if (focusedAgent && !liveAgents.some((a) => a.agentId === focusedAgent.agentId)) {
      return [...liveAgents, focusedAgent];
    }
    return liveAgents;
  }, [focusedAgent, liveAgents]);

  const runSnapshotAction = useCallback(
    async (
      key: string,
      fn: () => Promise<CockpitSnapshot>,
      successMsg?: string | ((next: CockpitSnapshot) => string)
    ) => {
      setBusyKeys((prev) => {
        const next = new Set(prev);
        next.add(key);
        return next;
      });
      setErrorMsg(null);
      try {
        const next = await fn();
        applySnapshot(next);
        if (successMsg) {
          flashFeedback(typeof successMsg === "function" ? successMsg(next) : successMsg);
        }
      } catch (err) {
        setErrorMsg(localizeBackendError(String(err)));
      } finally {
        setBusyKeys((prev) => {
          if (!prev.has(key)) return prev;
          const next = new Set(prev);
          next.delete(key);
          return next;
        });
      }
    },
    [applySnapshot, flashFeedback]
  );

  const scheduleContextSyncRetry = useCallback((syncKey: string, seq: number) => {
    if (selectPlanSeqRef.current !== seq) return;
    if (lastSyncedContextRef.current === syncKey) {
      lastSyncedContextRef.current = null;
    }
    if (contextRetryCountRef.current >= 2) return;
    contextRetryCountRef.current += 1;
    if (contextRetryTimerRef.current !== null) {
      window.clearTimeout(contextRetryTimerRef.current);
    }
    contextRetryTimerRef.current = window.setTimeout(() => {
      contextRetryTimerRef.current = null;
      setContextRetryTick((n) => n + 1);
    }, 600);
  }, []);

  // 乐观切换聚焦 Agent：立即更新本地视图并后台同步上下文，使用单调序号丢弃乱序旧响应。
  const handleSelectAgent = useCallback(
    (agent: ConnectedAgentSummary) => {
      setExplicitFocus(agent.agentId);
      setShowAllAccounts(false);
      const syncKey = `${agent.activePoolId ?? ""}::${agent.agentId}`;
      contextRetryCountRef.current = 0;
      if (contextRetryTimerRef.current !== null) {
        window.clearTimeout(contextRetryTimerRef.current);
        contextRetryTimerRef.current = null;
      }
      lastSyncedContextRef.current = syncKey;
      const seq = (selectPlanSeqRef.current += 1);
      void cockpitSelectPlan(agent.activePoolId ?? null, agent.agentId)
        .then((next) => {
          if (selectPlanSeqRef.current === seq) {
            contextRetryCountRef.current = 0;
            applySnapshot(next);
          }
        })
        .catch(() => scheduleContextSyncRetry(syncKey, seq));
    },
    [applySnapshot, scheduleContextSyncRetry]
  );

  // 抽屉真正可见时自动把当前聚焦 Agent（及其方案）同步给后端，避免隐藏预热窗改写状态或读到旧模型。
  useEffect(() => {
    if (!isDrawerVisible) {
      lastSyncedContextRef.current = null;
      return;
    }
    if (!isTauri || !focusedAgent || !snapshot) return;
    const targetPoolId = focusedAgent.activePoolId ?? null;
    const syncKey = `${targetPoolId ?? ""}::${focusedAgent.agentId}`;
    const alreadySynced =
      snapshot.selectedAgentId === focusedAgent.agentId &&
      (!targetPoolId || snapshot.selectedPoolId === targetPoolId);
    if (alreadySynced || lastSyncedContextRef.current === syncKey) return;
    lastSyncedContextRef.current = syncKey;
    const seq = (selectPlanSeqRef.current += 1);
    let cancelled = false;
    void cockpitSelectPlan(targetPoolId, focusedAgent.agentId)
      .then((next) => {
        if (!cancelled && selectPlanSeqRef.current === seq) {
          contextRetryCountRef.current = 0;
          applySnapshot(next);
        }
      })
      .catch(() => {
        if (!cancelled) scheduleContextSyncRetry(syncKey, seq);
      });
    return () => {
      cancelled = true;
    };
  }, [
    applySnapshot,
    contextRetryTick,
    isDrawerVisible,
    isTauri,
    focusedAgent,
    scheduleContextSyncRetry,
    snapshot,
  ]);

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
    const seq = (captureSeqRef.current += 1);
    setExcludeCapture(next);
    setErrorMsg(null);
    try {
      await capsuleSetExcludeCapture(next);
    } catch (err) {
      if (captureSeqRef.current === seq) setExcludeCapture(!next);
      setErrorMsg(localizeBackendError(String(err)));
    }
  }, [excludeCapture]);

  const handleTogglePin = useCallback(async () => {
    const next = !pinned;
    const seq = (pinSeqRef.current += 1);
    setPinned(next);
    setErrorMsg(null);
    try {
      await capsuleSetPinned(next);
      flashFeedback(
        t(next ? "cockpit.capsule.actionPinned" : "cockpit.capsule.actionUnpinned")
      );
    } catch (err) {
      if (pinSeqRef.current === seq) setPinned(!next);
      setErrorMsg(localizeBackendError(String(err)));
    }
  }, [flashFeedback, pinned, t]);

  const capturePointer = (e: React.PointerEvent<HTMLElement>) => {
    try {
      e.currentTarget.setPointerCapture?.(e.pointerId);
    } catch {
      /* 某些环境（如 jsdom）不支持 pointer capture */
    }
  };

  const releasePointer = (e: React.PointerEvent<HTMLElement>) => {
    try {
      e.currentTarget.releasePointerCapture?.(e.pointerId);
    } catch {
      /* ignore */
    }
  };

  const handleHeaderPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (
      (typeof e.button === "number" && e.button !== 0) ||
      !isTauri ||
      (e.target as HTMLElement).closest("button, a, select, input")
    ) {
      return;
    }
    capturePointer(e);
    headerDragStartRef.current = { x: e.screenX, y: e.screenY };
  };

  const handleHeaderPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const start = headerDragStartRef.current;
    if (!start) return;
    if ((e.buttons & 1) === 0) {
      headerDragStartRef.current = null;
      return;
    }
    const dx = Math.abs(e.screenX - start.x);
    const dy = Math.abs(e.screenY - start.y);
    if (dx > 8 || dy > 8) {
      headerDragStartRef.current = null;
      if (isTauri) {
        void import("@tauri-apps/api/window")
          .then(({ getCurrentWindow }) => getCurrentWindow().startDragging())
          .catch(() => {});
      }
    }
  };

  const handleHeaderPointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    releasePointer(e);
    headerDragStartRef.current = null;
  };

  const handleHeaderPointerCancel = (e: React.PointerEvent<HTMLDivElement>) => {
    releasePointer(e);
    headerDragStartRef.current = null;
  };

  const handleEdgePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (typeof e.button === "number" && e.button !== 0) return;
    capturePointer(e);
    dragStartRef.current = { x: e.screenX, y: e.screenY };
  };

  const handleEdgePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const start = dragStartRef.current;
    if (!start) return;
    if ((e.buttons & 1) === 0) {
      dragStartRef.current = null;
      return;
    }
    const dx = Math.abs(e.screenX - start.x);
    const dy = Math.abs(e.screenY - start.y);
    if (dx > 8 || dy > 8) {
      // startDragging() 会接管并吞掉后续 pointerup，必须立即清空拖拽标记；
      // 悬浮握柄态保持到 capsule://mode 吸附事件返回再恢复耳片形态。
      dragStartRef.current = null;
      setIsDraggingHandle(true);
      // 极端情况下（startDragging 失败或窗口未产生 Moved 事件）不会有吸附事件回来，
      // 用安全兜底定时器恢复形态，避免握柄长期停在拖拽态。
      if (dragResetTimerRef.current !== null) {
        window.clearTimeout(dragResetTimerRef.current);
      }
      dragResetTimerRef.current = window.setTimeout(() => {
        dragResetTimerRef.current = null;
        setIsDraggingHandle(false);
      }, 4000);
      if (isTauri) {
        void import("@tauri-apps/api/window")
          .then(({ getCurrentWindow }) => getCurrentWindow().startDragging())
          .catch(() => {});
      }
    }
  };

  const handleEdgePointerCancel = (e: React.PointerEvent<HTMLDivElement>) => {
    releasePointer(e);
    dragStartRef.current = null;
    if (dragResetTimerRef.current !== null) {
      window.clearTimeout(dragResetTimerRef.current);
      dragResetTimerRef.current = null;
    }
    setIsDraggingHandle(false);
  };

  const handleEdgePointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    releasePointer(e);
    const start = dragStartRef.current;
    dragStartRef.current = null;
    if (dragResetTimerRef.current !== null) {
      window.clearTimeout(dragResetTimerRef.current);
      dragResetTimerRef.current = null;
    }
    setIsDraggingHandle(false);
    if (start) {
      void applyMode("expanded");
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
        return agent.clientRunning
          ? t("cockpit.capsule.agentRunning")
          : t("cockpit.capsule.agentIdle");
    }
  };

  const agentBadgeClass = (agent: ConnectedAgentSummary): string => {
    if (agent.status === "idle" && agent.clientRunning) {
      return AGENT_STATUS_BADGE_CLASS.active;
    }
    return AGENT_STATUS_BADGE_CLASS[agent.status];
  };

  const healthLevel: CockpitHealthLevel = !gatewayRunning
    ? "idle"
    : (snapshot?.healthLevel ?? "idle");
  const dotClass = HEALTH_DOT_CLASS[healthLevel];
  const hasInFlight = (snapshot?.inFlightRequests.length ?? 0) > 0;
  const pausedCount = snapshot?.pausedAgents.length ?? 0;
  const bottleneck = snapshot?.bottleneck ?? null;

  // 当前聚焦 Agent 的主卡信息（优先与该 Agent 绑定的方案瓶颈/实测出口对齐；
  // 若聚焦 Agent 当前无有效方案，禁止回退展示无关方案的全局出口）
  const activePoolId = focusedAgent
    ? (focusedAgent.activePoolId ?? null)
    : (snapshot?.selectedPoolId ?? null);
  const bottleneckMatchesFocus =
    bottleneck !== null &&
    (focusedAgent
      ? activePoolId !== null && bottleneck.poolId === activePoolId
      : !activePoolId || bottleneck.poolId === activePoolId);
  const heroBottleneck =
    focusedAgent?.bottleneck ?? (bottleneckMatchesFocus ? bottleneck : null);
  const resetShort = formatShortTime(heroBottleneck?.resetAt);
  const fetchedShort = formatShortTime(heroBottleneck?.fetchedAt);

  useEffect(() => {
    bodyScrollRef.current?.scrollTo?.({ top: 0 });
  }, [effectiveFocus]);

  // macOS 原生滑入动画（240ms）期间暂缓首次贴合高度，避免中途 setFrame 打断动画；打开完成后即时贴合。
  useEffect(() => {
    if (!isDrawerVisible) {
      openAnimReadyRef.current = false;
      return;
    }
    if (!useNativeDrawerAnim || !isTauri) {
      openAnimReadyRef.current = true;
      return;
    }
    openAnimReadyRef.current = false;
    const timer = window.setTimeout(() => {
      openAnimReadyRef.current = true;
      const surfaceEl = surfaceRef.current;
      const bodyEl = bodyScrollRef.current;
      const bodyContentEl = bodyContentRef.current;
      if (isClosingRef.current || !surfaceEl || !bodyEl || !bodyContentEl) return;
      const chromeH = Math.max(0, surfaceEl.offsetHeight - bodyEl.clientHeight);
      const naturalCardH = chromeH + bodyContentEl.offsetHeight + 10;
      const targetH = Math.max(120, Math.min(520, Math.ceil(naturalCardH) + 12));
      if (Math.abs(targetH - lastSentHeightRef.current) < 2) return;
      lastSentHeightRef.current = targetH;
      void capsuleSetMode("expanded", targetH).catch(() => {});
    }, 260);
    return () => {
      window.clearTimeout(timer);
    };
  }, [isDrawerVisible, isTauri, useNativeDrawerAnim]);

  // 展开态实时按内容自然高度贴合抽屉窗口（锁住顶部、仅伸缩下边），避免卡片下方透明窗口遮挡桌面或拦截右键。
  useEffect(() => {
    if (!isDrawerVisible) {
      lastSentHeightRef.current = 0;
      return;
    }
    if (windowRole !== "drawer" || !isTauri) return;

    const syncHeight = () => {
      if (isClosingRef.current || !openAnimReadyRef.current) return;
      const surfaceEl = surfaceRef.current;
      const bodyEl = bodyScrollRef.current;
      const bodyContentEl = bodyContentRef.current;
      if (!surfaceEl || !bodyEl || !bodyContentEl) return;
      const chromeH = Math.max(0, surfaceEl.offsetHeight - bodyEl.clientHeight);
      const naturalCardH = chromeH + bodyContentEl.offsetHeight + 10;
      const targetH = Math.max(120, Math.min(520, Math.ceil(naturalCardH) + 12));
      if (Math.abs(targetH - lastSentHeightRef.current) < 2) return;
      lastSentHeightRef.current = targetH;
      void capsuleSetMode("expanded", targetH).catch(() => {});
    };

    const rafId = window.requestAnimationFrame(syncHeight);
    let ro: ResizeObserver | undefined;
    if (typeof ResizeObserver !== "undefined") {
      ro = new ResizeObserver(syncHeight);
      if (bodyContentRef.current) ro.observe(bodyContentRef.current);
    }
    return () => {
      window.cancelAnimationFrame(rafId);
      ro?.disconnect();
    };
  }, [
    isDrawerVisible,
    isTauri,
    windowRole,
    effectiveFocus,
    showAllAccounts,
    showOfflineAgents,
    errorMsg,
    feedbackMsg,
  ]);

  const scopedAccounts = useMemo(() => {
    if (!activePoolId) return [];
    const all = snapshot?.miniAccounts ?? [];
    const heroId =
      heroBottleneck?.accountId ?? focusedAgent?.activeAccountId ?? null;
    return all
      .filter(
        (acc) =>
          acc.accountId !== heroId &&
          Array.isArray(acc.poolIds) &&
          acc.poolIds.includes(activePoolId)
      )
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

  const scopedClaimableCount = useMemo(
    () => scopedAccounts.filter((acc) => acc.claimStatus === "available").length,
    [scopedAccounts]
  );
  const scopedUniqueToolIds = useMemo(
    () => Array.from(new Set(scopedAccounts.map((acc) => acc.toolId))),
    [scopedAccounts]
  );

  const scopedAccountGroups = useMemo(() => {
    const orderList = getToolDisplayOrder();
    const orderIndex = new Map(orderList.map((id, idx) => [id, idx]));
    const map = new Map<string, typeof scopedAccounts>();
    for (const acc of scopedAccounts) {
      const bucket = map.get(acc.toolId);
      if (bucket) {
        bucket.push(acc);
      } else {
        map.set(acc.toolId, [acc]);
      }
    }
    return Array.from(map.entries())
      .map(([toolId, accounts]) => {
        const hasClaimable = accounts.some((a) => a.claimStatus === "available");
        const minRemainingPct = accounts.reduce(
          (min, a) =>
            a.hasTotal && a.remainingPercent != null ? Math.min(min, a.remainingPercent) : min,
          101
        );
        return {
          toolId,
          toolName: getToolBrandMeta(toolId).name,
          accounts,
          hasClaimable,
          minRemainingPct,
        };
      })
      .sort((a, b) => {
        if (a.hasClaimable !== b.hasClaimable) return a.hasClaimable ? -1 : 1;
        if (a.minRemainingPct !== b.minRemainingPct) return a.minRemainingPct - b.minRemainingPct;
        const oa = orderIndex.get(a.toolId) ?? Number.MAX_SAFE_INTEGER;
        const ob = orderIndex.get(b.toolId) ?? Number.MAX_SAFE_INTEGER;
        if (oa !== ob) return oa - ob;
        return a.toolName.localeCompare(b.toolName);
      });
  }, [scopedAccounts]);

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

  // 贴边把手态（28×88 透明窗留足阴影呼吸区；20×72 贴边半圆角把手 + 清晰 3px 健康/品牌色竖条 + 方向箭头悬停微移）
  if (
    windowRole === "handle" ||
    (windowRole === "combined" &&
      (mode === "docked_left" || mode === "docked_right" || mode === "collapsed"))
  ) {
    const isLeft = mode === "docked_left" || (mode === "collapsed" && dockSide === "left");
    const barColor = isDraggingHandle
      ? "bg-brand-500"
      : pausedCount > 0
        ? "bg-rose-500"
        : dotClass;
    return (
      <div
        onContextMenu={(e) => e.preventDefault()}
        className={`flex ${previewMode ? "h-full w-full" : "h-screen w-screen"} items-center bg-transparent py-2 ${
          isDraggingHandle
            ? "justify-center px-1"
            : isLeft
              ? "justify-start pr-2"
              : "justify-end pl-2"
        }`}
      >
        <div
          role="button"
          tabIndex={0}
          onPointerDown={handleEdgePointerDown}
          onPointerMove={handleEdgePointerMove}
          onPointerUp={handleEdgePointerUp}
          onPointerCancel={handleEdgePointerCancel}
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              void applyMode("expanded");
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
          className={`capsule-edge-tab group flex cursor-pointer select-none flex-col items-center justify-center gap-1.5 transition-opacity duration-150 ${
            windowRole === "combined" && isTransitioning
              ? "pointer-events-none opacity-0"
              : "opacity-95 hover:opacity-100"
          } ${
            isDraggingHandle
              ? "capsule-edge-tab-dragging h-[64px] w-[20px] rounded-full"
              : isLeft
                ? "capsule-edge-tab-left h-[72px] w-[20px] rounded-r-xl rounded-l-none"
                : "h-[72px] w-[20px] rounded-l-xl rounded-r-none"
          }`}
        >
          <span
            className={`w-[3px] rounded-full transition-transform duration-150 ${
              isDraggingHandle ? "h-8" : "h-7 group-hover:scale-y-110"
            } ${barColor} ${
              hasInFlight && gatewayRunning && pausedCount === 0 && mode !== "expanded"
                ? "animate-pulse"
                : ""
            }`}
            aria-hidden="true"
          />
          {isDraggingHandle ? (
            <span className="h-1 w-1 rounded-full bg-brand-500/80" aria-hidden="true" />
          ) : isLeft ? (
            <ChevronRight
              className="h-3 w-3 text-zinc-500 transition-transform duration-150 group-hover:translate-x-0.5 group-hover:text-brand-600 dark:text-zinc-400 dark:group-hover:text-brand-400"
              aria-hidden="true"
            />
          ) : (
            <ChevronLeft
              className="h-3 w-3 text-zinc-500 transition-transform duration-150 group-hover:-translate-x-0.5 group-hover:text-brand-600 dark:text-zinc-400 dark:group-hover:text-brand-400"
              aria-hidden="true"
            />
          )}
        </div>
      </div>
    );
  }

  const isDockedLeft = dockSide === "left";
  const isDrawerOpen = useNativeDrawerAnim
    ? true
    : windowRole === "drawer"
      ? drawerRevealed
      : drawerRevealed && !isTransitioning;

  // 展开驾驶舱态（窗口高度随内容贴合，顶部锚定、底部无多余透明遮挡区；由外部点击监听与收起按钮控制收起）
  return (
    <div
      onContextMenu={(e) => e.preventDefault()}
      className={`flex ${previewMode ? "h-full w-full" : "h-screen w-screen"} flex-col justify-start bg-transparent p-1.5`}
    >
      <div
        ref={surfaceRef}
        className={`capsule-surface flex max-h-full w-full flex-col overflow-hidden rounded-2xl text-xs text-zinc-900 dark:text-zinc-100 ${
          useNativeDrawerAnim
            ? ""
            : `capsule-drawer-motion ${
                isDrawerOpen
                  ? "capsule-drawer-open"
                  : isDockedLeft
                    ? "capsule-drawer-closed-l pointer-events-none"
                    : "capsule-drawer-closed-r pointer-events-none"
              }`
        }`}
      >
        {/* Zone 1: Header (Gateway Status + Window Actions, draggable) */}
        <div
          onPointerDown={handleHeaderPointerDown}
          onPointerMove={handleHeaderPointerMove}
          onPointerUp={handleHeaderPointerUp}
          onPointerCancel={handleHeaderPointerCancel}
          style={{ backgroundColor: "var(--surface-sidebar)" }}
          className="flex shrink-0 cursor-grab select-none items-center justify-between gap-2 border-b border-zinc-200/70 px-3 py-2 active:cursor-grabbing dark:border-white/[0.08]"
        >
          <div className="flex min-w-0 items-center gap-1.5">
            <span
              className={`h-2 w-2 shrink-0 rounded-full ${
                snapshot === null
                  ? "bg-zinc-300 dark:bg-zinc-600"
                  : gatewayRunning
                    ? dotClass
                    : "bg-zinc-400 dark:bg-zinc-600"
              } ${hasInFlight && gatewayRunning && isDrawerVisible ? "animate-pulse" : ""}`}
              aria-hidden="true"
            />
            <span className="truncate font-semibold tabular-nums text-zinc-800 dark:text-zinc-100">
              {snapshot === null
                ? "--"
                : gatewayRunning
                  ? t("cockpit.capsule.gatewayRunning", { port: gatewayPort })
                  : t("cockpit.capsule.gatewayStopped")}
            </span>
            {snapshot !== null && !gatewayRunning && (
              <button
                type="button"
                disabled={busyKeys.has("gateway:toggle")}
                onClick={() =>
                  void runSnapshotAction(
                    "gateway:toggle",
                    () => cockpitToggleGateway(),
                    (next) =>
                      t("cockpit.capsule.actionGatewayStarted", {
                        port: next.gatewayPort ?? gatewayPort,
                      })
                  )
                }
                className="inline-flex shrink-0 items-center gap-1 rounded-full bg-brand-600 px-2.5 py-0.5 text-[10px] font-medium text-white transition-colors hover:bg-brand-700 disabled:opacity-60 dark:bg-brand-400 dark:text-zinc-950 dark:hover:bg-brand-300"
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
                disabled={busyKeys.has("gateway:toggle")}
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
              aria-pressed={pinned}
              aria-label={t(pinned ? "cockpit.capsule.pinOff" : "cockpit.capsule.pinOn")}
              title={t(pinned ? "cockpit.capsule.pinOff" : "cockpit.capsule.pinOn")}
              onClick={() => void handleTogglePin()}
              className={`flex h-6 w-6 items-center justify-center rounded-md transition-colors ${
                pinned
                  ? "border border-brand-400/50 bg-brand-500/15 text-brand-600 dark:border-brand-500/40 dark:text-brand-300"
                  : "text-zinc-500 hover:bg-zinc-200/70 hover:text-zinc-800 dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
              }`}
            >
              {pinned ? (
                <PinOff className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <Pin className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </button>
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
              {isDockedLeft ? (
                <PanelLeftClose className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <PanelRightClose className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </button>
          </div>
        </div>

        {/* Inline error feedback */}
        {errorMsg && (
          <div
            role="alert"
            className="flex shrink-0 items-center justify-between gap-2 border-b border-rose-200 bg-rose-50 px-3 py-1.5 text-[11px] text-rose-700 dark:border-rose-900/50 dark:bg-rose-950/60 dark:text-rose-200"
          >
            <span className="truncate" title={errorMsg}>
              {errorMsg}
            </span>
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
          ref={bodyScrollRef}
          className="capsule-scroll min-h-0 flex-1 overflow-y-auto px-3 pb-2.5 pt-0"
        >
          <div ref={bodyContentRef} className="space-y-2">
          {/* 顶部留白占位（配合 space-y-2 维持初始 10px 呼吸距，同时让 sticky top-0 严丝合缝贴齐顶栏无漏缝） */}
          <div className="h-0.5 shrink-0" aria-hidden="true" />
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

          {/* First-use compact tip (shown once until dismissed) */}
          {!tipDismissed && connectedAgents.length > 0 && (
            <div
              role="note"
              data-testid="cockpit-first-use-tip"
              className="flex items-start justify-between gap-2 rounded-lg border border-brand-200/70 bg-brand-50/75 px-2.5 py-1.5 text-[10px] leading-snug text-brand-900 dark:border-brand-800/50 dark:bg-brand-950/35 dark:text-brand-200"
            >
              <span className="min-w-0 flex-1">{t("cockpit.capsule.firstUseTip")}</span>
              <button
                type="button"
                aria-label={t("cockpit.capsule.dismissTip")}
                onClick={() => {
                  setCockpitTipDismissed(true);
                  setTipDismissed(true);
                }}
                className="shrink-0 rounded p-0.5 text-brand-700/80 transition-colors hover:bg-brand-200/60 hover:text-brand-900 dark:text-brand-300/80 dark:hover:bg-brand-900/60 dark:hover:text-brand-100"
              >
                <X className="h-3 w-3" aria-hidden="true" />
              </button>
            </div>
          )}

          {/* Zone 2: Agent Focus Rail (运行中/活跃优先；全未启动且在总览态时不堆冗余芯片) */}
          {connectedAgents.length > 1 &&
            (liveAgents.length > 0 || effectiveFocus !== "all") && (
              <div className="no-scrollbar flex items-center gap-1 overflow-x-auto pb-0.5">
                <button
                  type="button"
                  aria-pressed={effectiveFocus === "all"}
                  onClick={() => {
                    lastSyncedContextRef.current = null;
                    setExplicitFocus("all");
                  }}
                  className={`chip chip-outline shrink-0 px-2.5 py-1 text-[11px] transition-transform duration-100 active:scale-[0.97] ${
                    effectiveFocus === "all" ? "chip-active" : ""
                  }`}
                >
                  {t("cockpit.capsule.allAgents", { count: connectedAgents.length })}
                </button>
                {railAgents.map((agent) => {
                  const selected = effectiveFocus === agent.agentId;
                  return (
                    <button
                      key={agent.agentId}
                      type="button"
                      aria-pressed={selected}
                      onClick={() => handleSelectAgent(agent)}
                      className={`chip chip-outline shrink-0 gap-1.5 px-2 py-0.5 text-[11px] transition-transform duration-100 active:scale-[0.97] ${
                        selected ? "chip-active" : ""
                      }`}
                    >
                      <AgentBrandIcon agentId={agent.agentId} size="xs" />
                      <span className="max-w-[84px] truncate">{agent.agentName}</span>
                      {agent.inFlightCount > 0 ? (
                        <span
                          className={`h-1.5 w-1.5 rounded-full ${
                            isDrawerVisible ? "animate-pulse" : ""
                          } ${
                            selected ? "bg-white dark:bg-zinc-950" : "bg-brand-500"
                          }`}
                        />
                      ) : agent.paused ? (
                        <span className="h-1.5 w-1.5 rounded-full bg-rose-500" />
                      ) : agent.clientRunning ? (
                        <span
                          className={`h-1.5 w-1.5 rounded-full ${
                            selected ? "bg-white/90 dark:bg-zinc-950/80" : "bg-emerald-500"
                          }`}
                        />
                      ) : null}
                    </button>
                  );
                })}
              </div>
            )}

          {/* Zone 3A: Empty State (no connected Agents) */}
          {snapshot !== null && connectedAgents.length === 0 && (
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
                    {localizeBackendError(bottleneck.quotaText)}
                  </span>
                </div>
              )}
            </div>
          )}

          {/* Zone 3B: Focused Agent Identity / Context Strip */}
          {(connectedAgents.length > 0 ||
            visibleAlerts.length > 0 ||
            standaloneOverrides.length > 0) && (
            <div key={effectiveFocus} className="capsule-tab-panel-in space-y-2">
          {focusedAgent &&
            (connectedAgents.length > 1 ? (
              <div className="flex items-center justify-between gap-2 px-0.5">
                <div className="flex min-w-0 items-center gap-1.5">
                  <span
                    className={`shrink-0 rounded-full px-1.5 py-0 text-[10px] font-medium ${agentBadgeClass(focusedAgent)}`}
                  >
                    {agentStatusLabel(focusedAgent)}
                  </span>
                  {focusedAgent.activePoolName && (
                    <span className="truncate text-[11px] text-zinc-500 dark:text-zinc-400">
                      {t("cockpit.capsule.planLabel", {
                        plan: localizeBackendError(focusedAgent.activePoolName),
                      })}
                    </span>
                  )}
                </div>
                <button
                  type="button"
                  disabled={
                    busyKeys.has(
                    `${focusedAgent.paused ? "resume" : "pause"}:${focusedAgent.agentId}`
                  )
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
                      ? "border-brand-300 bg-brand-50 text-brand-700 hover:bg-brand-100 dark:border-brand-800 dark:bg-brand-950/60 dark:text-brand-300 dark:hover:bg-brand-900/60"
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
              <div className="flex items-center justify-between gap-2 px-0.5">
                <div className="flex min-w-0 flex-1 items-center gap-2">
                  <AgentBrandIcon agentId={focusedAgent.agentId} size="sm" />
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-1.5">
                      <span className="truncate font-semibold text-zinc-900 dark:text-zinc-100">
                        {focusedAgent.agentName}
                      </span>
                      <span
                        className={`shrink-0 rounded-full px-1.5 py-0 text-[10px] font-medium ${agentBadgeClass(focusedAgent)}`}
                      >
                        {agentStatusLabel(focusedAgent)}
                      </span>
                    </div>
                    {focusedAgent.activePoolName && (
                      <div className="truncate text-[10px] text-zinc-500 dark:text-zinc-400">
                        {t("cockpit.capsule.planLabel", {
                          plan: localizeBackendError(focusedAgent.activePoolName),
                        })}
                      </div>
                    )}
                  </div>
                </div>
                <button
                  type="button"
                  disabled={
                    busyKeys.has(
                    `${focusedAgent.paused ? "resume" : "pause"}:${focusedAgent.agentId}`
                  )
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
                      ? "border-brand-300 bg-brand-50 text-brand-700 hover:bg-brand-100 dark:border-brand-800 dark:bg-brand-950/60 dark:text-brand-300 dark:hover:bg-brand-900/60"
                      : "border-zinc-200/80 bg-white text-zinc-700 hover:bg-zinc-100 dark:border-white/[0.08] dark:bg-white/[0.04] dark:text-zinc-200 dark:hover:bg-white/[0.08]"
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
                          bucket: alert.bucketLabel
                            ? ` [${localizeBackendError(alert.bucketLabel)}]`
                            : "",
                          quota: localizeBackendError(alert.quotaText),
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
                      disabled={busyKeys.has(`dismiss:${alert.id}`)}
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
                    className="flex items-center justify-between gap-2 rounded-lg border border-brand-200/80 bg-brand-50/70 px-2.5 py-1.5 text-[11px] text-brand-900 dark:border-brand-800/60 dark:bg-brand-950/35 dark:text-brand-100"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        <span className="shrink-0 rounded bg-brand-100 px-1 py-0 text-[10px] font-medium text-brand-800 dark:bg-brand-900/60 dark:text-brand-200">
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
                        <div className="mt-0.5 leading-snug text-[10px] text-brand-700/90 dark:text-brand-300/85">
                          {t("cockpit.capsule.tempPinnedHint")}
                        </div>
                      )}
                    </div>
                    <button
                      type="button"
                      disabled={busyKeys.has(key)}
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
                      className="inline-flex shrink-0 items-center gap-1 rounded-md border border-brand-300/80 bg-white px-2 py-1 text-[11px] font-medium text-brand-800 transition-colors hover:bg-brand-100/70 disabled:opacity-60 dark:border-brand-700/70 dark:bg-zinc-900/80 dark:text-brand-200 dark:hover:bg-brand-950/60"
                    >
                      <RotateCcw className="h-3 w-3" aria-hidden="true" />
                      {t("cockpit.capsule.restoreDefaultBtn")}
                    </button>
                  </div>
                );
              })}
            </div>
          )}

          {/* Zone 3C: Multi-Agent Overview ("All" mode; 有运行中端时未启动端折叠收纳到底部) */}
          {effectiveFocus === "all" && connectedAgents.length > 0 && (() => {
            const primaryList = liveAgents.length > 0 ? liveAgents : connectedAgents;
            const collapsedList = liveAgents.length > 0 ? offlineAgents : [];
            const renderAgentRow = (agent: ConnectedAgentSummary) => {
              const actionKey = `${agent.paused ? "resume" : "pause"}:${agent.agentId}`;
              return (
                <div
                  key={agent.agentId}
                  className="surface-card flex items-center justify-between gap-2 p-2.5 transition-colors hover:border-brand-300/60 dark:hover:border-brand-700/50"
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
                          className={`shrink-0 rounded-full px-1.5 py-0 text-[10px] font-medium ${agentBadgeClass(agent)}`}
                        >
                          {agentStatusLabel(agent)}
                        </span>
                      </div>
                      <div className="mt-0.5 flex items-center gap-1.5 text-[10px] text-zinc-500 dark:text-zinc-400">
                        {agent.activeToolId && (
                          <UpstreamMemberIcon toolId={agent.activeToolId} size="xs" />
                        )}
                        <span className="truncate">
                          {agent.activeAccountLabel ??
                            (agent.activePoolName
                              ? localizeBackendError(agent.activePoolName)
                              : "--")}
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
                          {quotaBadgeText(agent.activeQuotaText)}
                        </span>
                      )}
                      {agent.lastOutputTps != null && agent.lastOutputTps > 0 && (
                        <span className="inline-flex items-center gap-0.5 font-mono text-[10px] font-medium tabular-nums text-brand-700 dark:text-brand-300">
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
                      disabled={busyKeys.has(actionKey)}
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
                          ? "border-brand-300 bg-brand-50 text-brand-700 hover:bg-brand-100 dark:border-brand-800 dark:bg-brand-950/60 dark:text-brand-300 dark:hover:bg-brand-900/60"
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
            };
            return (
              <div className="space-y-1.5">
                {primaryList.map(renderAgentRow)}
                {collapsedList.length > 0 && (
                  <div className="space-y-1.5 pt-0.5">
                    <button
                      type="button"
                      aria-expanded={showOfflineAgents}
                      onClick={() => setShowOfflineAgents((prev) => !prev)}
                      className="flex w-full items-center justify-between gap-2 rounded-lg border border-zinc-200/70 bg-zinc-50/70 px-2.5 py-1.5 text-[11px] text-zinc-600 transition-colors hover:bg-zinc-100/80 dark:border-white/[0.06] dark:bg-white/[0.03] dark:text-zinc-400 dark:hover:bg-white/[0.06]"
                    >
                      <span className="font-medium">
                        {t("cockpit.capsule.offlineAgentsTitle")} ({collapsedList.length})
                      </span>
                      <span className="inline-flex shrink-0 items-center gap-1.5">
                        {!showOfflineAgents && (
                          <span className="flex items-center -space-x-1.5" aria-hidden="true">
                            {collapsedList.slice(0, 5).map((a) => (
                              <span
                                key={a.agentId}
                                className="inline-flex rounded-full bg-[var(--surface-card)] p-[1px] ring-1 ring-zinc-200 dark:ring-white/15"
                              >
                                <AgentBrandIcon agentId={a.agentId} size="xs" />
                              </span>
                            ))}
                          </span>
                        )}
                        <ChevronDown
                          className={`h-3.5 w-3.5 shrink-0 text-zinc-400 transition-transform duration-150 ${
                            showOfflineAgents ? "rotate-180" : ""
                          }`}
                          aria-hidden="true"
                        />
                      </span>
                    </button>
                    {showOfflineAgents && (
                      <div className="capsule-expand-in space-y-1.5">
                        {collapsedList.map(renderAgentRow)}
                      </div>
                    )}
                  </div>
                )}
              </div>
            );
          })()}

          {/* Zone 3D: Single-Agent Hero Route Card + Scoped Accounts */}
          {focusedAgent && (
            <>
              <div className="surface-card space-y-2.5 p-3">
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
                              <span className="badge badge-brand px-1.5 py-0 text-[10px]">
                                {t("cockpit.capsule.tempPinnedBadge")}
                              </span>
                            )}
                          </div>
                          {heroBottleneck.bucketLabel && (
                            <div className="truncate text-[10px] text-zinc-500 dark:text-zinc-400">
                              {localizeBackendError(heroBottleneck.bucketLabel)}
                            </div>
                          )}
                        </div>
                      </div>
                      {(() => {
                        const parts = splitQuotaParts(
                          localizeBackendError(heroBottleneck.quotaText)
                        );
                        return (
                          <div className="shrink-0 text-right">
                            <div
                              className={`font-mono text-xl font-bold leading-none tracking-tight tabular-nums ${quotaTextColor(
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
                          className={`h-full w-full origin-left rounded-full transition-transform duration-200 ${progressBarColor(
                            Math.max(0, Math.min(100, heroBottleneck.remainingPercent!))
                          )}`}
                          style={{
                            transform: `scaleX(${Math.max(0, Math.min(100, heroBottleneck.remainingPercent!)) / 100})`,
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
                        <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-1 border-t border-zinc-200/60 pt-2 text-[11px] dark:border-white/[0.06]">
                          <span className="inline-flex items-center gap-1.5 font-mono tabular-nums">
                            <span className="inline-flex items-center gap-1 font-sans text-zinc-500 dark:text-zinc-400">
                              <Zap
                                className="h-3 w-3 shrink-0 text-brand-600 dark:text-brand-400"
                                aria-hidden="true"
                              />
                              {t("cockpit.capsule.speedLabel")}
                            </span>
                            {heroTps !== null ? (
                              <>
                                <span className="font-semibold text-brand-700 dark:text-brand-300">
                                  {t("cockpit.capsule.tpsUnit", { tps: heroTps })}
                                </span>
                                {heroTtftSec && (
                                  <span className="text-[10px] text-zinc-500 dark:text-zinc-400">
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
                          {(fetchedShort || resetShort) && (
                            <span className="flex items-center gap-2 text-[10px] tabular-nums text-zinc-400 dark:text-zinc-500">
                              {fetchedShort && (
                                <span>{t("cockpit.banner.fetchedAt", { time: fetchedShort })}</span>
                              )}
                              {resetShort && (
                                <span>{t("cockpit.banner.resetAt", { time: resetShort })}</span>
                              )}
                            </span>
                          )}
                        </div>
                      );
                    })()}

                    {heroOverride && (
                      <div
                        className={`flex items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-[10px] ${
                          heroOverride.previousRecovered
                            ? "bg-emerald-50 text-emerald-800 dark:bg-emerald-950/45 dark:text-emerald-200"
                            : "bg-brand-50/70 text-brand-900 dark:bg-brand-950/35 dark:text-brand-200"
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
                            busyKeys.has(
                            `clear:${heroOverride.poolId}:${heroOverride.modelId}`
                          )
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

                    {heroBottleneck.poolId &&
                      heroBottleneck.modelId &&
                      heroBottleneck.sameModelAlternatives.length > 0 && (
                        <div className="space-y-1 border-t border-zinc-200/70 pt-2 dark:border-white/[0.06]">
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
                                  disabled={busyKeys.has(key)}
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
                                  className="inline-flex items-center gap-1.5 rounded-lg border border-zinc-200/80 bg-zinc-50 px-2 py-1 text-[11px] font-medium text-zinc-800 transition-colors hover:border-brand-300 hover:bg-brand-50/50 disabled:opacity-60 dark:border-white/[0.08] dark:bg-white/[0.04] dark:text-zinc-100 dark:hover:border-brand-700/60 dark:hover:bg-brand-950/40"
                                >
                                  <UpstreamMemberIcon toolId={alt.toolId} size="xs" />
                                  <span>{alt.label}</span>
                                  <span
                                    className={`font-mono text-[10px] font-semibold tabular-nums ${quotaTextColor(
                                      alt.hasTotal ? alt.remainingPercent : null
                                    )}`}
                                  >
                                    {quotaBadgeText(alt.quotaText)}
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
                        {focusedAgent.activeQuotaText
                          ? localizeBackendError(focusedAgent.activeQuotaText)
                          : "--"}
                      </span>
                    </div>
                    {(() => {
                      const heroTps =
                        focusedAgent.lastOutputTps != null && focusedAgent.lastOutputTps > 0
                          ? focusedAgent.lastOutputTps
                          : null;
                      const heroTtftSec = formatTtftSec(focusedAgent.lastTtftMs);
                      return (
                        <div className="flex items-center justify-between gap-2 border-t border-zinc-200/60 pt-2 text-[11px] dark:border-white/[0.06]">
                          <span className="inline-flex items-center gap-1 text-zinc-500 dark:text-zinc-400">
                            <Zap
                              className="h-3 w-3 shrink-0 text-brand-600 dark:text-brand-400"
                              aria-hidden="true"
                            />
                            {t("cockpit.capsule.speedLabel")}
                          </span>
                          <span className="font-mono tabular-nums">
                            {heroTps !== null ? (
                              <>
                                <span className="font-semibold text-brand-700 dark:text-brand-300">
                                  {t("cockpit.capsule.tpsUnit", { tps: heroTps })}
                                </span>
                                {heroTtftSec && (
                                  <span className="text-[10px] text-zinc-500 dark:text-zinc-400">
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

              {/* Scoped Plan Accounts (collapsed by default with overlapping provider icon stack; single outer scroll + sticky toggle bar) */}
              {scopedAccounts.length > 0 && (
                <div className="surface-card overflow-clip">
                  <button
                    type="button"
                    aria-expanded={showAllAccounts}
                    onClick={() => setShowAllAccounts((prev) => !prev)}
                    style={{ backgroundColor: "var(--surface-card)" }}
                    className={`sticky top-0 z-10 flex w-full items-center justify-between gap-2 px-2.5 py-2 text-left text-[11px] font-medium text-zinc-600 transition-colors hover:bg-zinc-100/70 hover:text-zinc-900 dark:text-zinc-300 dark:hover:bg-white/[0.04] dark:hover:text-zinc-100 ${
                      showAllAccounts
                        ? "rounded-t-xl border-b border-zinc-200/70 dark:border-white/[0.06]"
                        : "rounded-xl"
                    }`}
                  >
                    <span className="inline-flex min-w-0 items-center gap-1.5">
                      <span className="truncate">{t("cockpit.capsule.planAccountsTitle")}</span>
                      <span className="shrink-0 font-mono text-[10px] text-zinc-400 dark:text-zinc-500">
                        ({scopedAccounts.length})
                      </span>
                      {scopedClaimableCount > 0 && (
                        <span className="badge badge-warn px-1.5 py-0 text-[10px]">
                          <Sparkles className="h-2.5 w-2.5" aria-hidden="true" />
                          {t("cockpit.capsule.claimable")}
                        </span>
                      )}
                    </span>
                    <span className="inline-flex shrink-0 items-center gap-1.5">
                      {!showAllAccounts && scopedUniqueToolIds.length > 0 && (
                        <span
                          className="flex items-center -space-x-1.5"
                          aria-hidden="true"
                          data-testid="scoped-provider-icon-stack"
                        >
                          {scopedUniqueToolIds.slice(0, 5).map((tid) => (
                            <span
                              key={tid}
                              className="inline-flex rounded-full bg-[var(--surface-card)] p-[1px] ring-1 ring-zinc-200 dark:ring-white/15"
                            >
                              <UpstreamMemberIcon toolId={tid} size="xs" />
                            </span>
                          ))}
                          {scopedUniqueToolIds.length > 5 && (
                            <span className="inline-flex h-4 min-w-4 items-center justify-center rounded-full bg-zinc-200 px-1 font-mono text-[9px] font-semibold text-zinc-700 ring-1 ring-[var(--surface-card)] dark:bg-zinc-700 dark:text-zinc-200">
                              +{scopedUniqueToolIds.length - 5}
                            </span>
                          )}
                        </span>
                      )}
                      <ChevronDown
                        className={`h-3.5 w-3.5 shrink-0 text-zinc-400 transition-transform duration-150 ${
                          showAllAccounts ? "rotate-180" : ""
                        }`}
                        aria-hidden="true"
                      />
                    </span>
                  </button>
                  {showAllAccounts && (
                    <div className="capsule-expand-in divide-y divide-zinc-200/60 dark:divide-white/[0.06]">
                      {scopedAccountGroups.map((group) => (
                        <div
                          key={group.toolId}
                          data-testid={`scoped-account-group-${group.toolId}`}
                        >
                          <div className="flex items-center justify-between gap-2 bg-zinc-50/80 px-2.5 py-1 dark:bg-white/[0.025]">
                            <span className="inline-flex min-w-0 items-center gap-1.5">
                              <UpstreamMemberIcon toolId={group.toolId} size="xs" />
                              <span className="truncate text-[10px] font-semibold text-zinc-600 dark:text-zinc-300">
                                {group.toolName}
                              </span>
                            </span>
                            <span className="shrink-0 font-mono text-[10px] tabular-nums text-zinc-400 dark:text-zinc-500">
                              {group.accounts.length}
                            </span>
                          </div>
                          <div className="divide-y divide-zinc-200/40 dark:divide-white/[0.04]">
                            {group.accounts.map((acc) => (
                              <div
                                key={acc.accountId}
                                className="flex items-center justify-between gap-2 py-1.5 pl-6 pr-2.5"
                              >
                                <span className="truncate text-[11px] font-medium text-zinc-700 dark:text-zinc-200">
                                  {acc.label}
                                </span>
                                <div className="flex shrink-0 items-center gap-1.5">
                                  {acc.claimStatus === "available" && (
                                    <button
                                      type="button"
                                      onClick={() => void handleOpenMain({ nav: "all" })}
                                      className="inline-flex items-center gap-0.5 rounded-full bg-amber-100 px-1.5 py-0 text-[10px] font-medium text-amber-800 transition-colors hover:bg-amber-200 dark:bg-amber-900/50 dark:text-amber-200 dark:hover:bg-amber-900"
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
                                    {quotaBadgeText(acc.quotaText)}
                                  </span>
                                </div>
                              </div>
                            ))}
                          </div>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              )}
            </>
          )}
          </div>
          )}
          </div>
        </div>
      </div>
    </div>
  );
}
