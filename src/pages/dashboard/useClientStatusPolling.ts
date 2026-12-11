import { useEffect } from "react";

const CLIENT_STATUS_POLL_MS = 12_000;

/**
 * 客户端启停低频轮询。
 *
 * 仅在页面可见时探测，避免后台窗口持续执行进程查询；窗口重新可见时立即补一次。
 */
export function useClientStatusPolling(enabled: boolean, poll: () => void) {
  useEffect(() => {
    if (!enabled) return;
    const tick = () => {
      if (typeof document !== "undefined" && document.visibilityState !== "visible") return;
      poll();
    };
    const timer = window.setInterval(tick, CLIENT_STATUS_POLL_MS);
    const onVisible = () => {
      if (document.visibilityState === "visible") tick();
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [enabled, poll]);
}
