import React, {
  cloneElement,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";

export interface TooltipProps {
  content: React.ReactNode;
  subtitle?: string;
  shortcut?: string;
  statusDotClass?: string;
  side?: "right" | "top" | "bottom";
  delayMs?: number;
  disabled?: boolean;
  /** 长文案允许换行展示，默认保持单行截断 */
  wrap?: boolean;
  children: React.ReactElement<Record<string, unknown>>;
}

/**
 * 即时自绘悬浮 Tooltip：
 * 替代原生 `title` 的 ~800ms 延迟与系统气泡，专用于折叠态侧栏图标与快捷键提示。
 */
export function Tooltip({
  content,
  subtitle,
  shortcut,
  statusDotClass,
  side = "right",
  delayMs = 120,
  disabled = false,
  wrap = false,
  children,
}: TooltipProps) {
  const [visible, setVisible] = useState(false);
  const [coords, setCoords] = useState<{ top: number; left: number }>({
    top: -9999,
    left: -9999,
  });
  const anchorRef = useRef<HTMLElement | null>(null);
  const tipRef = useRef<HTMLDivElement | null>(null);
  const timerRef = useRef<number | null>(null);
  const tooltipId = useId();

  const clearTimer = useCallback(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  const hide = useCallback(() => {
    clearTimer();
    setVisible(false);
  }, [clearTimer]);

  const scheduleShow = useCallback(
    (target: HTMLElement) => {
      anchorRef.current = target;
      clearTimer();
      timerRef.current = window.setTimeout(() => {
        timerRef.current = null;
        setVisible(true);
      }, delayMs);
    },
    [clearTimer, delayMs]
  );

  useEffect(() => clearTimer, [clearTimer]);

  useEffect(() => {
    if (disabled) {
      hide();
    }
  }, [disabled, hide]);

  const updatePosition = useCallback(() => {
    const anchor = anchorRef.current;
    const tip = tipRef.current;
    if (!anchor || !tip) return;
    const rect = anchor.getBoundingClientRect();
    const tipWidth = tip.offsetWidth;
    const tipHeight = tip.offsetHeight;
    const gap = 8;
    const margin = 8;

    let top = 0;
    let left = 0;

    if (side === "right") {
      left = rect.right + gap;
      top = rect.top + rect.height / 2 - tipHeight / 2;
      if (left + tipWidth > window.innerWidth - margin) {
        left = Math.max(margin, rect.left - tipWidth - gap);
      }
    } else if (side === "top") {
      left = rect.left + rect.width / 2 - tipWidth / 2;
      top = rect.top - tipHeight - gap;
      if (top < margin) {
        top = rect.bottom + gap;
      }
    } else {
      left = rect.left + rect.width / 2 - tipWidth / 2;
      top = rect.bottom + gap;
      if (top + tipHeight > window.innerHeight - margin) {
        top = rect.top - tipHeight - gap;
      }
    }

    top = Math.max(margin, Math.min(top, window.innerHeight - tipHeight - margin));
    left = Math.max(margin, Math.min(left, window.innerWidth - tipWidth - margin));
    setCoords((prev) => (prev.top === top && prev.left === left ? prev : { top, left }));
  }, [side]);

  useLayoutEffect(() => {
    if (!visible) return;
    updatePosition();
    let posRafId: number | null = null;
    const schedulePositionUpdate = () => {
      if (posRafId !== null && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(posRafId);
      }
      if (typeof requestAnimationFrame === "function") {
        posRafId = requestAnimationFrame(() => {
          posRafId = null;
          updatePosition();
        });
      } else {
        updatePosition();
      }
    };
    const onResize = () => schedulePositionUpdate();
    const onScroll = (e: Event) => {
      const target = e.target;
      // `Node.contains(window)` 会抛 TypeError：window 级 scroll 的 target 不是 Node
      if (target instanceof Node && tipRef.current?.contains(target)) {
        return;
      }
      schedulePositionUpdate();
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        hide();
      }
    };
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", onResize);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      if (posRafId !== null && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(posRafId);
      }
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", onResize);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [visible, updatePosition, hide, content, subtitle, shortcut]);

  if (disabled) {
    return children;
  }

  const childProps = children.props as {
    onMouseEnter?: (e: React.MouseEvent<HTMLElement>) => void;
    onMouseLeave?: (e: React.MouseEvent<HTMLElement>) => void;
    onFocus?: (e: React.FocusEvent<HTMLElement>) => void;
    onBlur?: (e: React.FocusEvent<HTMLElement>) => void;
    onPointerDown?: (e: React.PointerEvent<HTMLElement>) => void;
    "aria-describedby"?: string;
  };

  const mergedDescribedBy = visible
    ? [childProps["aria-describedby"], tooltipId].filter(Boolean).join(" ")
    : childProps["aria-describedby"];

  const wrappedChild = cloneElement(children, {
    "aria-describedby": mergedDescribedBy,
    onMouseEnter: (e: React.MouseEvent<HTMLElement>) => {
      childProps.onMouseEnter?.(e);
      scheduleShow(e.currentTarget);
    },
    onMouseLeave: (e: React.MouseEvent<HTMLElement>) => {
      childProps.onMouseLeave?.(e);
      hide();
    },
    onFocus: (e: React.FocusEvent<HTMLElement>) => {
      childProps.onFocus?.(e);
      let isFocusVisible = true;
      try {
        isFocusVisible = e.currentTarget.matches(":focus-visible");
      } catch {
        // 旧版 WKWebView（macOS < 12.3）不支持 :focus-visible 选择器，降级为显示
        isFocusVisible = true;
      }
      if (isFocusVisible) {
        scheduleShow(e.currentTarget);
      }
    },
    onBlur: (e: React.FocusEvent<HTMLElement>) => {
      childProps.onBlur?.(e);
      hide();
    },
    onPointerDown: (e: React.PointerEvent<HTMLElement>) => {
      childProps.onPointerDown?.(e);
      hide();
    },
  });

  const tooltipNode = visible ? (
    <div
      id={tooltipId}
      ref={tipRef}
      role="tooltip"
      style={{ top: coords.top, left: coords.left }}
      className={`pointer-events-none fixed z-[110] ${wrap ? "max-w-[280px]" : "max-w-[240px]"} animate-tooltip-in rounded-lg border border-zinc-200/90 bg-zinc-900 px-2.5 py-1.5 text-left text-zinc-50 shadow-float dark:border-white/[0.12] dark:bg-zinc-800`}
    >
      <div className="flex items-center gap-1.5">
        {statusDotClass && (
          <span
            aria-hidden="true"
            className={`h-1.5 w-1.5 shrink-0 rounded-full ${statusDotClass}`}
          />
        )}
        <span
          className={`${wrap ? "whitespace-normal break-words" : "truncate"} text-label-xs font-medium leading-tight`}
        >
          {content}
        </span>
        {shortcut && (
          <kbd className="ml-1 shrink-0 rounded border border-white/15 bg-white/10 px-1 py-0.5 font-mono text-label-xs leading-none text-zinc-300">
            {shortcut}
          </kbd>
        )}
      </div>
      {subtitle && (
        <div
          className={`mt-0.5 ${wrap ? "whitespace-normal break-words" : "truncate"} text-label-xs leading-tight text-zinc-400`}
        >
          {subtitle}
        </div>
      )}
    </div>
  ) : null;

  return (
    <>
      {wrappedChild}
      {tooltipNode &&
        (typeof document !== "undefined" ? createPortal(tooltipNode, document.body) : tooltipNode)}
    </>
  );
}
