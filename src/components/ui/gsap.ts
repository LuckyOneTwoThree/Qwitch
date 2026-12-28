import { useCallback, useEffect, useRef } from "react";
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
  soft: "power3.out",
  outFast: "power2.out",
} as const;

/**
 * 主视图切换编排：新视图淡入下落。
 *
 * 为什么用 GSAP 而不是 CSS animation：
 *   - CSS animation 一旦播放无法中断，用户在 200ms 内连续切 3 个视图时
 *     会看到三个动画叠加的「抖动」；GSAP 的 overwrite 可以干净地杀掉前一个。
 *   - 退场需要「等旧内容走完再进新内容」的时序，CSS 无法表达。
 *
 * ⚠️ 时序说明：这里的编排是「进」这一侧，退场由调用方决定。
 * 主仪表盘的 nav 状态被全站十几处引用（命令面板、托盘跳转、外部事件…），
 * 若在这里拦截退场就得把 nav 拆成「目标态 + 展示态」两份，
 * 中间会出现「状态已经是 B、界面还显示 A」的错位窗口。
 * 因此主视图只做入场；**局部 tab 切换**（设置页标签、引导页步骤）
 * 组件自己持有状态、可以安全延迟换内容，用 useSceneExit + useSceneEnter
 * 做真正的「先退后进」。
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
  viewKey: string,
  options?: { skipInitial?: boolean }
) {
  const previousKeyRef = useRef<string | null>(null);

  useGSAP(
    () => {
      const scope = scopeRef.current;
      if (!scope) return;

      const previousKey = previousKeyRef.current;
      previousKeyRef.current = viewKey;

      if (options?.skipInitial && previousKey === null) {
        return;
      }

      const root =
        scope.querySelector<HTMLElement>('[data-view-pane][data-active="true"]') ??
        scope.querySelector<HTMLElement>("[data-view-root]");
      if (!root) return;

      if (prefersReducedMotion()) {
        gsap.set(root, { opacity: 1 });
        return;
      }

      // 纯 opacity 轻过渡（130ms）：避免整屏 DOM 位移与合成层反复创建/销毁导致 Windows WebView2 掉帧与字体亚像素闪烁。
      gsap.fromTo(
        root,
        { opacity: 0 },
        {
          opacity: 1,
          duration: 0.13,
          ease: EASE.outFast,
          overwrite: "auto",
          clearProps: "opacity",
        }
      );
    },
    { dependencies: [viewKey], scope: scopeRef }
  );
}

/**
 * 局部视图「退场」：把当前场景淡出上移，返回一个 Promise。
 *
 * 配合 useSceneEnter 使用，可以做到「旧内容先走完 → 换内容 → 新内容再进来」，
 * 中间不留空窗、不出现硬切。
 *
 * 适用于组件自己持有 tab 状态的场景（设置页标签栏、引导页步骤、
 * Agent 绑定页子标签）。这些场景延迟换内容是安全的——状态只有一个来源。
 *
 * @param scopeRef 场景容器
 * @param selector 场景根节点选择器（约定式：data-scene-root）
 */
export function useSceneExit(
  scopeRef: React.RefObject<HTMLElement | null>,
  selector = "[data-scene-root]"
) {
  const activeTweenRef = useRef<gsap.core.Tween | null>(null);

  const exit = useCallback(() => {
    const scope = scopeRef.current;
    const el = scope?.querySelector<HTMLElement>(selector);
    if (!el) return Promise.resolve();
    if (prefersReducedMotion()) {
      gsap.set(el, { opacity: 1, y: 0 });
      return Promise.resolve();
    }
    return new Promise<void>((resolve) => {
      let settled = false;
      const finish = () => {
        if (settled) return;
        settled = true;
        resolve();
      };
      activeTweenRef.current?.kill();
      activeTweenRef.current = gsap.to(el, {
        opacity: 0,
        y: -6,
        duration: MOTION.fast,
        ease: EASE.outFast,
        overwrite: "auto",
        onComplete: () => {
          activeTweenRef.current = null;
          finish();
        },
        onInterrupt: finish,
      });
    });
  }, [scopeRef, selector]);

  const cancel = useCallback(() => {
    const scope = scopeRef.current;
    const el = scope?.querySelector<HTMLElement>(selector);
    activeTweenRef.current?.kill();
    activeTweenRef.current = null;
    if (el) {
      gsap.set(el, { opacity: 1, y: 0, clearProps: "transform,opacity" });
    }
  }, [scopeRef, selector]);

  return { exit, cancel };
}

/**
 * 局部视图「进场」：新场景挂载后淡入下落。
 *
 * useGSAP 内部走 layout effect，因此会在浏览器绘制前把初始状态设好，
 * 不会出现「新内容先以不透明状态闪一帧再淡入」。
 */
export function useSceneEnter(
  scopeRef: React.RefObject<HTMLElement | null>,
  deps: unknown[],
  selector = "[data-scene-root]",
  options?: { skipInitial?: boolean }
) {
  const hasMountedRef = useRef(false);

  useGSAP(
    () => {
      if (options?.skipInitial && !hasMountedRef.current) {
        hasMountedRef.current = true;
        return;
      }
      hasMountedRef.current = true;
      const el = scopeRef.current?.querySelector<HTMLElement>(selector);
      if (!el) return;
      if (prefersReducedMotion()) {
        gsap.set(el, { opacity: 1, y: 0 });
        return;
      }
      gsap.fromTo(
        el,
        { opacity: 0, y: 8 },
        {
          opacity: 1,
          y: 0,
          duration: MOTION.base,
          ease: EASE.soft,
          overwrite: "auto",
          clearProps: "transform,opacity",
        }
      );
    },
    { dependencies: deps, scope: scopeRef }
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

export { gsap, useGSAP };
