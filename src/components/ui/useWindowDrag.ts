import { useCallback, useEffect, useRef } from "react";
import type { PointerEvent as ReactPointerEvent } from "react";

function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

function startDragging() {
  void import("@tauri-apps/api/window")
    .then(({ getCurrentWindow }) => getCurrentWindow().startDragging())
    .catch(() => {});
}

export function useWindowDrag(options?: {
  threshold?: number;
  isInteractiveTarget?: (target: EventTarget | null) => boolean;
}) {
  const optionsRef = useRef(options);
  optionsRef.current = options;
  const cleanupRef = useRef<(() => void) | null>(null);

  useEffect(
    () => () => {
      cleanupRef.current?.();
    },
    []
  );

  const onMouseDown = useCallback(
    (e: {
      button?: number;
      clientX?: number;
      clientY?: number;
      target: EventTarget | null;
    }) => {
      if (e.button !== 0 || optionsRef.current?.isInteractiveTarget?.(e.target) || !isTauriRuntime()) {
        return;
      }
      cleanupRef.current?.();
      const startX = e.clientX ?? 0;
      const startY = e.clientY ?? 0;
      let moved = false;
      const cleanup = () => {
        window.removeEventListener("mousemove", onMove);
        window.removeEventListener("mouseup", cleanup);
        window.removeEventListener("blur", cleanup);
        if (cleanupRef.current === cleanup) {
          cleanupRef.current = null;
        }
      };
      const onMove = (ev: MouseEvent) => {
        if (moved) return;
        if (Math.hypot(ev.clientX - startX, ev.clientY - startY) < (optionsRef.current?.threshold ?? 4)) {
          return;
        }
        moved = true;
        cleanup();
        startDragging();
      };
      cleanupRef.current = cleanup;
      window.addEventListener("mousemove", onMove);
      window.addEventListener("mouseup", cleanup);
      window.addEventListener("blur", cleanup);
    },
    []
  );

  return { onMouseDown };
}

function isDefaultInteractiveTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  return Boolean(
    target.closest("button, a, input, select, textarea, [role='button'], [data-no-drag]")
  );
}

/**
 * 基于 Pointer Events 的拖拽与轻点手势（用于胶囊顶栏与贴边把手）：
 * - 默认忽略交互元素，避免 `setPointerCapture` 劫持顶栏按钮 `click`；
 * - 仅在 Tauri 运行时且 `enabled !== false` 时触发原生窗口拖拽与 pointer capture；
 * - 松开按键或移交原生拖拽前释放 capture。
 */
export function usePointerWindowDrag(options?: {
  enabled?: boolean;
  ignoreInteractive?: boolean;
  threshold?: number;
  onDragStart?: () => void;
  onDragEnd?: () => void;
  onTap?: () => void;
}) {
  const optionsRef = useRef(options);
  optionsRef.current = options;
  const startRef = useRef<{ x: number; y: number } | null>(null);

  const cancel = useCallback(() => {
    startRef.current = null;
  }, []);

  const capture = (e: ReactPointerEvent<HTMLElement>) => {
    try {
      e.currentTarget.setPointerCapture?.(e.pointerId);
    } catch {
      /* 某些环境（如 jsdom）不支持 pointer capture */
    }
  };

  const release = (e: ReactPointerEvent<HTMLElement>) => {
    try {
      e.currentTarget.releasePointerCapture?.(e.pointerId);
    } catch {
      /* ignore */
    }
  };

  const onPointerDown = useCallback((e: ReactPointerEvent<HTMLElement>) => {
    if (typeof e.button === "number" && e.button !== 0) return;
    if (optionsRef.current?.ignoreInteractive !== false && isDefaultInteractiveTarget(e.target)) {
      return;
    }
    const canDrag = optionsRef.current?.enabled !== false && isTauriRuntime();
    if (!canDrag && !optionsRef.current?.onTap) return;
    if (canDrag) capture(e);
    startRef.current = { x: e.screenX, y: e.screenY };
  }, []);

  const onPointerMove = useCallback((e: ReactPointerEvent<HTMLElement>) => {
    const start = startRef.current;
    if (!start) return;
    if ((e.buttons & 1) === 0) {
      release(e);
      startRef.current = null;
      optionsRef.current?.onDragEnd?.();
      return;
    }
    const threshold = optionsRef.current?.threshold ?? 8;
    if (Math.abs(e.screenX - start.x) > threshold || Math.abs(e.screenY - start.y) > threshold) {
      release(e);
      startRef.current = null;
      optionsRef.current?.onDragStart?.();
      if (optionsRef.current?.enabled !== false && isTauriRuntime()) {
        startDragging();
      }
    }
  }, []);

  const onPointerUp = useCallback((e: ReactPointerEvent<HTMLElement>) => {
    release(e);
    const start = startRef.current;
    startRef.current = null;
    optionsRef.current?.onDragEnd?.();
    if (start) optionsRef.current?.onTap?.();
  }, []);

  const onPointerCancel = useCallback((e: ReactPointerEvent<HTMLElement>) => {
    release(e);
    startRef.current = null;
    optionsRef.current?.onDragEnd?.();
  }, []);

  return { onPointerDown, onPointerMove, onPointerUp, onPointerCancel, cancel };
}
