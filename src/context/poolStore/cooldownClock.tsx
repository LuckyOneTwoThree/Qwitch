import React, { createContext, useContext, useEffect, useMemo, useState } from "react";
import type { AccountPool } from "../../types/pool";

const CooldownClockContext = createContext<number>(Date.now());
const CooldownBoundaryContext = createContext<number>(Date.now());

export function useCooldownNowMs(): number {
  return useContext(CooldownClockContext);
}

/** 只在冷却到期边界刷新（而非每秒跳动），供无需逐秒倒计时的视图订阅。 */
export function useCooldownBoundaryMs(): number {
  return useContext(CooldownBoundaryContext);
}

export function CooldownClockProvider({
  pools,
  children,
}: {
  pools: AccountPool[];
  children: React.ReactNode;
}) {
  const [nowMs, setNowMs] = useState<number>(() => Date.now());
  const [boundaryMs, setBoundaryMs] = useState<number>(() => Date.now());

  const nextExpiryMs = useMemo(() => {
    let earliest: number | null = null;
    for (const p of pools) {
      for (const m of p.members) {
        if (typeof m.cooldownUntilMs === "number" && m.cooldownUntilMs > boundaryMs) {
          if (earliest === null || m.cooldownUntilMs < earliest) {
            earliest = m.cooldownUntilMs;
          }
        }
      }
    }
    return earliest;
  }, [pools, boundaryMs]);

  useEffect(() => {
    if (nextExpiryMs === null) return;
    let timer: number | null = null;
    const schedule = () => {
      if (timer !== null) {
        window.clearTimeout(timer);
        timer = null;
      }
      const delay = Math.max(50, nextExpiryMs - Date.now() + 50);
      timer = window.setTimeout(() => {
        setBoundaryMs(Date.now());
      }, delay);
    };
    const syncVisibility = () => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden") {
        if (timer !== null) {
          window.clearTimeout(timer);
          timer = null;
        }
      } else if (Date.now() >= nextExpiryMs) {
        setBoundaryMs(Date.now());
      } else {
        schedule();
      }
    };
    syncVisibility();
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", syncVisibility);
    }
    return () => {
      if (timer !== null) {
        window.clearTimeout(timer);
      }
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", syncVisibility);
      }
    };
  }, [nextExpiryMs]);

  const hasActiveCooldown = useMemo(
    () =>
      pools.some((p) =>
        p.members.some((m) => typeof m.cooldownUntilMs === "number" && m.cooldownUntilMs > nowMs)
      ),
    [pools, nowMs]
  );

  useEffect(() => {
    if (!hasActiveCooldown) return;
    let timer: number | null = null;
    const startTimer = () => {
      if (timer !== null) return;
      timer = window.setInterval(() => {
        setNowMs(Date.now());
      }, 1000);
    };
    const stopTimer = () => {
      if (timer !== null) {
        window.clearInterval(timer);
        timer = null;
      }
    };
    const syncVisibility = () => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden") {
        stopTimer();
      } else {
        setNowMs(Date.now());
        startTimer();
      }
    };
    syncVisibility();
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", syncVisibility);
    }
    return () => {
      stopTimer();
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", syncVisibility);
      }
    };
  }, [hasActiveCooldown]);

  return (
    <CooldownBoundaryContext.Provider value={boundaryMs}>
      <CooldownClockContext.Provider value={nowMs}>
        {children}
      </CooldownClockContext.Provider>
    </CooldownBoundaryContext.Provider>
  );
}
