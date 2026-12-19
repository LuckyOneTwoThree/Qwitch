import { useCallback, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useGSAP } from "@gsap/react";
import gsap from "gsap";
import type { UsageTrendBucket } from "../../types/usage";
import { useI18n } from "../../i18n";
import { prefersReducedMotion } from "../ui/gsap";

/**
 * Token 消耗趋势（堆叠柱 + 跟随浮层）
 * ---------------------------------------------------------------------------
 * 四个刻意的改动：
 *
 * 1. 浮层跟随鼠标，而不是把读数渲染在图表下方。
 *    此前读数是普通流容器里的一块，鼠标一进图它就出现 → 整块内容被顶下去，
 *    图表在「跳」。现在读数是 absolute 浮层，位置由鼠标坐标决定。
 *
 * 2. 去掉固定 viewBox。
 *    此前 <svg viewBox="0 0 720 150" className="h-36 w-full">：
 *    SVG 默认 preserveAspectRatio=meet，容器变宽时图形会居中留白、
 *    9px 文字跟着缩小。现在按容器实际像素宽 1:1 绘制。
 *
 * 3. 柱高用 GSAP 从 0 生长。
 *    刷新数据时旧柱直接被新柱替换，看不出「涨了还是跌了」。
 *    现在数据变化时柱子从底部抽出，变化本身成为可读信号。
 *
 * 4. 宽度测量前置到首帧之前（useLayoutEffect）。
 *    此前初值是 DEFAULT_WIDTH(720)，首帧按 720px 画完，等 ResizeObserver
 *    回调才改成真实宽度 —— 图表先窄后宽地「跳」一下，这就是用户看到的
 *    「卡一下」。现在：挂载时同步量一次（布局阶段，浏览器还没绘制），
 *    之后由 ResizeObserver 只负责增量变化。
 *
 * 配套的两处性能修正：
 *   - 柱体生长的 GSAP 依赖改为**数据指纹**而不是数组引用：
 *     宽度变化不再重播生长动画，后端每次返回新数组也不会无谓重播。
 *   - 鼠标移动用 rAF 节流，浮层位置直接改 DOM style，
 *     只有「跨到另一根柱子」时才 setState —— 此前每次 mousemove 都会
 *     让整个 SVG（几十个 rect）跟着重渲染。
 *
 * 配色只取 --color-viz-*：图表色表达「数据类别」，
 * 不复用 .tone-* 语义色，避免同一个绿色在别处表示「成功」、
 * 在这里表示「缓存读取」。
 */

const CHART_HEIGHT = 168;
const AXIS_LEFT = 44;
const AXIS_RIGHT = 8;
const AXIS_TOP = 10;
const AXIS_BOTTOM = 24;
/**
 * 兜底宽度：只在**真的量不到**时使用（jsdom、display:none 的容器）。
 * 真实浏览器里首帧就能量到实际宽度，因此不会退化成「先 720 再跳满宽」。
 */
const DEFAULT_WIDTH = 720;
/** 浮层尺寸：用于靠近边缘时翻转方向 / 垂直钳制 */
const TOOLTIP_WIDTH = 184;
const TOOLTIP_HEIGHT = 132;

export interface UsageTrendChartProps {
  buckets: UsageTrendBucket[];
  loading?: boolean;
}

function formatCompact(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return String(Math.round(n));
}

/** y 轴刻度：取 3~4 条 human-friendly 的网格线 */
function niceTicks(max: number, count = 4): number[] {
  if (max <= 0) return [0];
  const rawStep = max / count;
  const mag = Math.pow(10, Math.floor(Math.log10(rawStep)));
  const norm = rawStep / mag;
  const step = (norm >= 5 ? 10 : norm >= 2 ? 5 : norm >= 1 ? 2 : 1) * mag;
  const ticks: number[] = [];
  for (let v = 0; v <= max + step * 0.001; v += step) {
    ticks.push(v);
  }
  if (ticks[ticks.length - 1] < max) ticks.push(ticks[ticks.length - 1] + step);
  return ticks;
}

export function UsageTrendChart({ buckets, loading = false }: UsageTrendChartProps) {
  const { t } = useI18n();
  const wrapRef = useRef<HTMLDivElement | null>(null);
  /** 实测容器宽度；0 表示还没量到（此时不渲染 SVG，避免画出 720px 的假宽度） */
  const [width, setWidth] = useState(0);
  /** 当前悬浮的柱子下标；null = 未悬浮 */
  const [hoverIndex, setHoverIndex] = useState<number | null>(null);
  /** 浮层位置用 ref 承载：鼠标移动时不触发 React 重渲染 */
  const hoverPosRef = useRef({ x: 0, y: 0 });
  const tooltipRef = useRef<HTMLDivElement | null>(null);
  const frameRef = useRef<number | null>(null);
  const barsRef = useRef<SVGGElement | null>(null);

  /**
   * 容器宽度测量。
   *
   * 用 useLayoutEffect 而不是 useGSAP：测量必须在浏览器绘制之前完成，
   * 否则第一帧会按默认宽度画出来，用户看到图表「跳」一下才铺满。
   * ResizeObserver 只负责挂载之后的增量变化。
   */
  useLayoutEffect(() => {
    if (loading) return;
    const el = wrapRef.current;
    if (!el) return;

    const measure = () => {
      const w = el.clientWidth;
      // 量不到时退回兜底宽度：jsdom 与 display:none 的容器里 clientWidth 恒为 0，
      // 不兜底的话图表会整块不渲染（而不是画错宽度）。
      const next = w > 0 ? w : DEFAULT_WIDTH;
      setWidth((prev) => (prev === next ? prev : next));
    };

    // 同步量一次：布局阶段执行，浏览器尚未绘制 → 用户看不到中间宽度。
    measure();

    if (typeof ResizeObserver === "undefined") {
      const onResize = () => measure();
      window.addEventListener("resize", onResize);
      return () => window.removeEventListener("resize", onResize);
    }
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [loading]);

  const maxTotal = useMemo(
    () =>
      Math.max(
        1,
        ...buckets.map((b) => b.inputTokens + b.cacheWriteTokens + b.cacheReadTokens + b.outputTokens + b.estimatedTokens)
      ),
    [buckets]
  );

  const plotW = Math.max(40, width - AXIS_LEFT - AXIS_RIGHT);
  const plotH = CHART_HEIGHT - AXIS_TOP - AXIS_BOTTOM;
  const slotW = buckets.length > 0 ? plotW / buckets.length : plotW;
  const barW = Math.max(3, Math.min(26, slotW * 0.62));
  const ticks = niceTicks(maxTotal);
  const scaleMax = ticks[ticks.length - 1] || 1;
  const yOf = (v: number) => AXIS_TOP + plotH - (v / scaleMax) * plotH;

  /**
   * 数据指纹：只有当桶的**数值**真的变了才重播生长动画。
   *
   * 此前依赖是数组引用，而后端每次返回都是新数组、宽度变化也会重播，
   * 于是「进页面 → 宽度定下来 → 数据到位」会连看两次柱体从 0 长出来。
   */
  const dataSignature = useMemo(
    () =>
      buckets
        .map(
          (b) =>
            `${b.label}:${b.inputTokens}:${b.cacheWriteTokens}:${b.cacheReadTokens}:${b.outputTokens}:${b.estimatedTokens}:${b.requestCount}`
        )
        .join("|"),
    [buckets]
  );

  /**
   * 柱高补间：数据变化时从 0 长出来。
   *
   * 三处刻意：
   *   1. 补间对象是「每个桶的整根柱」而不是每个分段——分段各自缩放会让
   *      堆叠柱在动画过程中错位（每段以自己的底边为原点）。
   *   2. stagger 用 amount 而不是 each：桶数随时间范围变化（7 天 / 30 天），
   *      用 each 会让总时长随桶数线性膨胀；amount 把错峰总量钉死在 120ms 内，
   *      保证任何数据密度下单次动效都不超过 420ms。
   *   3. 依赖用数据指纹而不是数组引用 / width：
   *      容器宽度变化不该让图表重新「生长」一次——那会读成一次数据变更。
   */
  useGSAP(
    () => {
      if (prefersReducedMotion()) return;
      const g = barsRef.current;
      if (!g) return;
      const groups = g.querySelectorAll<SVGGElement>("[data-bar-group]");
      if (groups.length === 0) return;
      gsap.fromTo(
        groups,
        { scaleY: 0 },
        {
          scaleY: 1,
          duration: 0.32,
          ease: "power3.out",
          stagger: { amount: 0.12, from: "start" },
          transformOrigin: "bottom",
          clearProps: "transform",
        }
      );
    },
    { dependencies: [dataSignature, width > 0], scope: wrapRef }
  );

  /** 浮层落点：靠近右缘翻转到鼠标左侧，垂直方向钳制在图表高度内。 */
  const placeTooltip = useCallback(
    (el: HTMLElement, x: number, y: number) => {
      el.style.left = `${
        x + 12 + TOOLTIP_WIDTH > width ? Math.max(0, x - 12 - TOOLTIP_WIDTH) : Math.max(0, x + 12)
      }px`;
      el.style.top = `${Math.min(
        Math.max(0, y - 8),
        Math.max(0, CHART_HEIGHT - TOOLTIP_HEIGHT)
      )}px`;
    },
    [width]
  );

  // 浮层刚挂载时也要落到正确位置（此时还没有 mousemove 事件）。
  useLayoutEffect(() => {
    if (hoverIndex === null) return;
    const el = tooltipRef.current;
    if (!el) return;
    placeTooltip(el, hoverPosRef.current.x, hoverPosRef.current.y);
  }, [hoverIndex, placeTooltip]);

  useLayoutEffect(
    () => () => {
      if (frameRef.current !== null) {
        cancelAnimationFrame(frameRef.current);
      }
    },
    []
  );

  const handleMove = useCallback(
    (e: React.MouseEvent<SVGSVGElement>) => {
      if (buckets.length === 0) return;
      const rect = e.currentTarget.getBoundingClientRect();
      const x = e.clientX - rect.left;
      const y = e.clientY - rect.top;
      hoverPosRef.current = { x, y };

      const idx = Math.floor((x - AXIS_LEFT) / slotW);
      if (idx < 0 || idx >= buckets.length) {
        setHoverIndex((prev) => (prev === null ? prev : null));
        return;
      }
      // 只有跨到另一根柱子才 setState —— 同柱内移动只改浮层位置。
      setHoverIndex((prev) => (prev === idx ? prev : idx));

      if (frameRef.current !== null) return;
      frameRef.current = requestAnimationFrame(() => {
        frameRef.current = null;
        const el = tooltipRef.current;
        if (!el) return;
        placeTooltip(el, hoverPosRef.current.x, hoverPosRef.current.y);
      });
    },
    [buckets.length, slotW, placeTooltip]
  );

  const hovered = hoverIndex !== null ? buckets[hoverIndex] : null;

  if (loading) {
    return (
      <div className="mt-3 space-y-2" aria-hidden="true">
        <div className="skeleton h-[168px] w-full rounded-card" />
      </div>
    );
  }

  // 宽度还没量到时不画 SVG：宁可这一帧什么都没有，
  // 也不要先画一张 720px 宽的图再跳成全宽。
  // 占位块必须挂同一个 ref——测量逻辑在 useLayoutEffect 里靠它拿到元素，
  // 忘了挂就会永远停在 width=0、图表整块不渲染。
  if (width <= 0) {
    return (
      <div ref={wrapRef} className="mt-3 h-[168px] w-full" aria-hidden="true" />
    );
  }

  return (
    <div ref={wrapRef} className="relative mt-3">
      <svg
        width={width}
        height={CHART_HEIGHT}
        role="img"
        aria-label={t("usage.trendTitle")}
        className="block touch-none select-none"
        onMouseMove={handleMove}
        onMouseLeave={() => setHoverIndex(null)}
      >
        {/* y 轴网格线 + 刻度 */}
        {ticks.map((tick) => (
          <g key={tick}>
            <line
              x1={AXIS_LEFT}
              x2={width - AXIS_RIGHT}
              y1={yOf(tick)}
              y2={yOf(tick)}
              className="stroke-zinc-200 dark:stroke-zinc-800"
              strokeDasharray={tick === 0 ? undefined : "3 4"}
            />
            <text
              x={AXIS_LEFT - 6}
              y={yOf(tick) + 3}
              textAnchor="end"
              className="fill-zinc-400 text-label-xs tabular-nums dark:fill-zinc-500"
            >
              {tick === 0 ? "0" : formatCompact(tick)}
            </text>
          </g>
        ))}

        {/* 悬浮竖线 */}
        {hoverIndex !== null && (
          <line
            x1={AXIS_LEFT + hoverIndex * slotW + slotW / 2}
            x2={AXIS_LEFT + hoverIndex * slotW + slotW / 2}
            y1={AXIS_TOP}
            y2={AXIS_TOP + plotH}
            className="stroke-brand-400/70 dark:stroke-brand-500/60"
            strokeWidth={1}
          />
        )}

        {/* 柱组 */}
        <g ref={barsRef}>
          {buckets.map((bucket, idx) => {
            const cx = AXIS_LEFT + idx * slotW + slotW / 2;
            const x = cx - barW / 2;

            const hEst = (bucket.estimatedTokens / scaleMax) * plotH;
            const hIn = ((bucket.inputTokens + bucket.cacheWriteTokens) / scaleMax) * plotH;
            const hCr = (bucket.cacheReadTokens / scaleMax) * plotH;
            const hOut = (bucket.outputTokens / scaleMax) * plotH;

            const yOut = AXIS_TOP + plotH - hOut;
            const yCr = yOut - hCr;
            const yIn = yCr - hIn;
            const yEst = yIn - hEst;

            const hasOnlyUnmeasuredReqs =
              bucket.requestCount > 0 &&
              bucket.totalTokens + bucket.estimatedTokens === 0;
            const isDimmed = hoverIndex !== null && hoverIndex !== idx;

            return (
              <g
                key={bucket.label}
                data-bar-group
                opacity={isDimmed ? 0.45 : 1}
                className="transition-opacity duration-150"
              >
                {hEst > 0 && (
                  <rect
                    data-bar
                    x={x}
                    y={yEst}
                    width={barW}
                    height={hEst}
                    rx={1.5}
                    className="fill-viz-estimated"
                  />
                )}
                {hIn > 0 && (
                  <rect data-bar x={x} y={yIn} width={barW} height={hIn} rx={1.5} className="fill-viz-input" />
                )}
                {hCr > 0 && (
                  <rect data-bar x={x} y={yCr} width={barW} height={hCr} rx={1.5} className="fill-viz-cache" />
                )}
                {hOut > 0 && (
                  <rect data-bar x={x} y={yOut} width={barW} height={hOut} rx={1.5} className="fill-viz-output" />
                )}
                {hasOnlyUnmeasuredReqs && (
                  <rect
                    x={x}
                    y={AXIS_TOP + plotH - 2}
                    width={barW}
                    height={2}
                    rx={1}
                    className="fill-viz-estimated"
                  />
                )}
              </g>
            );
          })}
        </g>

        {/* x 轴标签：按密度抽样，避免拥挤 */}
        {buckets.map((bucket, idx) => {
          const count = buckets.length;
          const step = Math.max(1, Math.ceil(count / Math.min(8, Math.max(2, Math.floor(plotW / 64)))));
          if (idx % step !== 0 && idx !== count - 1) return null;
          const cx = AXIS_LEFT + idx * slotW + slotW / 2;
          return (
            <text
              key={`${bucket.label}-x`}
              x={cx}
              y={CHART_HEIGHT - 6}
              textAnchor="middle"
              className="fill-zinc-400 text-label-xs tabular-nums dark:fill-zinc-500"
            >
              {bucket.label.length > 5 ? bucket.label.slice(5) : bucket.label}
            </text>
          );
        })}
      </svg>

      {/* 跟随浮层：绝对定位，不占据布局空间，因此不会顶动图表。
          位置由 rAF 节流后直接写 style，不经过 React 状态。 */}
      {hovered && hoverIndex !== null && (
        <div
          ref={tooltipRef}
          className="pointer-events-none absolute left-0 top-0 z-10 w-[184px] rounded-lg border border-zinc-200 bg-white px-2.5 py-2 text-label-xs shadow-float dark:border-zinc-700 dark:bg-zinc-900"
        >
          <div className="font-semibold tracking-[-0.01em] text-zinc-900 dark:text-zinc-100">
            {hovered.label}
          </div>
          <div className="mt-1 space-y-0.5 tabular-nums text-zinc-600 dark:text-zinc-300">
            <div className="flex items-center justify-between gap-3">
              <span className="inline-flex items-center gap-1.5">
                <span className="h-2 w-2 shrink-0 rounded-xs bg-viz-input" aria-hidden="true" />
                {t("usage.legendInput")}
              </span>
              <span>{formatCompact(hovered.inputTokens + hovered.cacheWriteTokens)}</span>
            </div>
            <div className="flex items-center justify-between gap-3">
              <span className="inline-flex items-center gap-1.5">
                <span className="h-2 w-2 shrink-0 rounded-xs bg-viz-cache" aria-hidden="true" />
                {t("usage.legendCacheRead")}
              </span>
              <span>{formatCompact(hovered.cacheReadTokens)}</span>
            </div>
            <div className="flex items-center justify-between gap-3">
              <span className="inline-flex items-center gap-1.5">
                <span className="h-2 w-2 shrink-0 rounded-xs bg-viz-output" aria-hidden="true" />
                {t("usage.legendOutput")}
              </span>
              <span>{formatCompact(hovered.outputTokens)}</span>
            </div>
            {hovered.estimatedTokens > 0 && (
              <div className="flex items-center justify-between gap-3">
                <span className="inline-flex items-center gap-1.5">
                  <span className="h-2 w-2 shrink-0 rounded-xs bg-viz-estimated" aria-hidden="true" />
                  {t("usage.legendEstimated")}
                </span>
                <span>{formatCompact(hovered.estimatedTokens)}</span>
              </div>
            )}
            <div className="mt-1 flex items-center justify-between gap-3 border-t border-zinc-200 pt-1 font-medium text-zinc-900 dark:border-zinc-700 dark:text-zinc-100">
              <span>{t("usage.colRequests")}</span>
              <span>
                {hovered.requestCount}
                {hovered.failedCount > 0 && (
                  <span className="ml-1 text-rose-600 dark:text-rose-400">
                    / {hovered.failedCount}
                  </span>
                )}
              </span>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
