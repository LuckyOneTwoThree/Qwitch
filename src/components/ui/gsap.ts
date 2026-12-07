import { useEffect, useRef } from "react";
import gsap from "gsap";
import { useGSAP } from "@gsap/react";

gsap.registerPlugin(useGSAP);

/**
 * 全局动效约定（Qwitch Motion）
 * ---------------------------------------------------------------------------
 * Qwitch 是高频桌面工具：用户每天要看它几十次。因此动效只有三个目标——
 *   1. 让「状态发生了变化」被看见（额度更新、计数变化、视图切换）
 *   2. 让「空间关系」被理解（列表从哪来、抽屉往哪去）
 *   3. 不制造噪音（不做滚动叙事、不做炫技入场）
 *
 * 所有动效都遵守三条硬规则：
 *   - 只动 transform / opacity，不动 layout 属性（width/height/top）
 *   - 单次交互的总时长不超过 420ms
 *   - prefers-reduced-motion 下退化为「瞬时切换」，但保留状态色变化
 */

/** 用户是否偏好减少动态效果。GSAP 侧的兜底，CSS 侧另有 @media 规则。 */
export function prefersReducedMotion(): boolean {
  if (typeof window === "undefined") return false;
  if (typeof window.matchMedia !== "function") return false;
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

/** 设计系统时长刻度（秒，与 index.css 的 --duration-* 一一对应）。 */
export const MOTION = {
  fast: 0.12,
  base: 0.2,
  slow: 0.32,
  scene: 0.42,
} as const;

/**
 * 与 index.css 的 --ease-soft / --ease-out-fast 等价，
 * 但 GSAP 需要字符串形式的 cubic-bezier，用 "cubic-bezier(...)" 直接传。
 */
export const EASE = {
  soft: "cubic-bezier(0.22, 1, 0.36, 1)",
  outFast: "cubic-bezier(0.2, 0.8, 0.2, 1)",
} as const;

/**
 * 主视图切换编排：新视图淡入下落，旧视图淡出上移。
 *
 * 为什么用 GSAP 而不是 CSS animation：
 *   - CSS animation 一旦播放无法中断，用户在 200ms 内连续切 3 个视图时
 *     会看到三个动画叠加的「抖动」；GSAP 的 overwrite 可以干净地杀掉前一个。
 *   - 退场需要「等旧内容走完再进新内容」的时序，CSS 无法表达。
 *
 * 实现上不额外包一层容器——主视图区里有 sticky 工具栏和 flex 分栏，
 * 任何额外包装都会破坏布局。改为约定式契约：视图根节点带
 * `data-view-root` 属性，GSAP 直接在作用域内接管它。
 *
 * @param scopeRef 视图容器（通常是主滚动区）
 * @param viewKey  视图标识，变化时触发切换
 */
export function useViewScene(
  scopeRef: React.RefObject<HTMLElement | null>,
  viewKey: string
) {
  const previousKeyRef = useRef<string | null>(null);

  useGSAP(
    () => {
      const scope = scopeRef.current;
      if (!scope) return;

      const previousKey = previousKeyRef.current;
      previousKeyRef.current = viewKey;

      const root = scope.querySelector<HTMLElement>("[data-view-root]");
      if (!root) return;

      if (prefersReducedMotion()) {
        gsap.set(root, { opacity: 1, y: 0 });
        return;
      }

      // 首次挂载：内容刚进 DOM，没有「旧视图」可退场，直接落位。
      if (previousKey === null) {
        gsap.fromTo(
          root,
          { opacity: 0, y: 6 },
          {
            opacity: 1,
            y: 0,
            duration: MOTION.slow,
            ease: EASE.soft,
            clearProps: "transform,opacity",
          }
        );
        return;
      }

      gsap.fromTo(
        root,
        { opacity: 0, y: 6 },
        {
          opacity: 1,
          y: 0,
          duration: MOTION.slow,
          ease: EASE.soft,
          overwrite: "auto",
          clearProps: "transform,opacity",
        }
      );
    },
    { dependencies: [viewKey], scope: scopeRef }
  );
}

/**
 * 列表入场：按序淡入。
 *
 * 刻意只对前 `limit` 项做 stagger：长列表（几十上百行）整体 stagger
 * 会让用户等太久才看到底部内容，而且会产生大量并发合成层。
 *
 * @param selector 相对 scope 的选择器
 */
export function useStaggerEntrance(
  scopeRef: React.RefObject<HTMLElement | null>,
  selector: string,
  trigger: unknown,
  options?: { limit?: number; stagger?: number; y?: number }
) {
  const { limit = 12, stagger = 0.035, y = 6 } = options ?? {};

  useGSAP(
    () => {
      const root = scopeRef.current;
      if (!root) return;
      if (prefersReducedMotion()) return;

      const items = Array.from(root.querySelectorAll<HTMLElement>(selector)).slice(0, limit);
      if (items.length === 0) return;

      gsap.fromTo(
        items,
        { opacity: 0, y },
        {
          opacity: 1,
          y: 0,
          duration: MOTION.base,
          ease: EASE.soft,
          stagger,
          overwrite: "auto",
          clearProps: "transform,opacity",
        }
      );
    },
    { dependencies: [trigger], scope: scopeRef }
  );
}

/**
 * 数值滚动：计数变化时从旧值补间到新值。
 *
 * 只对「看起来像计量值」的数字生效（百分比、毫秒、计数），
 * 不用于展示用户输入的固定文本。
 *
 * @param value 目标数值
 * @param format 把数值格式化为展示文本
 */
export function useCountUp(
  value: number,
  format: (n: number) => string
) {
  const elRef = useRef<HTMLSpanElement | null>(null);
  const previousRef = useRef<number | null>(null);

  useEffect(() => {
    const el = elRef.current;
    if (!el) return;

    const previous = previousRef.current;
    previousRef.current = value;

    if (previous === null || previous === value) {
      el.textContent = format(value);
      return;
    }
    if (prefersReducedMotion()) {
      el.textContent = format(value);
      return;
    }

    const proxy = { n: previous };
    const tween = gsap.to(proxy, {
      n: value,
      duration: MOTION.slow,
      ease: EASE.soft,
      onUpdate: () => {
        el.textContent = format(proxy.n);
      },
      onComplete: () => {
        el.textContent = format(value);
      },
    });

    return () => {
      tween.kill();
    };
  }, [value, format]);

  return elRef;
}

/**
 * 悬停微交互：抬升 + 阴影加深。
 *
 * 用 GSAP 而非 CSS :hover 的原因是要与「点击后的状态变化」协调——
 * 用户按住按钮时不能同时触发抬起动画。
 */
export function useHoverLift(ref: React.RefObject<HTMLElement | null>, enabled = true) {
  useEffect(() => {
    const el = ref.current;
    if (!el || !enabled) return;
    if (prefersReducedMotion()) return;

    const enter = () => {
      gsap.to(el, { y: -2, duration: MOTION.fast, ease: EASE.soft, overwrite: "auto" });
    };
    const leave = () => {
      gsap.to(el, { y: 0, duration: MOTION.base, ease: EASE.soft, overwrite: "auto" });
    };

    el.addEventListener("pointerenter", enter);
    el.addEventListener("pointerleave", leave);
    return () => {
      el.removeEventListener("pointerenter", enter);
      el.removeEventListener("pointerleave", leave);
    };
  }, [ref, enabled]);
}

export { gsap, useGSAP };
