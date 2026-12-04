import React, { useEffect, useId, useState } from "react";
import { Layers } from "lucide-react";
import { usePluginCatalog } from "../domain/pluginCatalog";
import { getToolBrandMeta as resolveToolBrandMeta } from "../domain/toolRegistry";
import { isApiProviderToolId } from "../types/apiProvider";
import type { AdapterManifest } from "../types/qwitch";
import { ApiProviderIconByToolId } from "./ApiProviderIcon";

export { getToolBrandMeta, type ToolBrandMeta } from "../domain/toolRegistry";

/**
 * 尺寸刻度对齐 4px 栅格：16 / 24 / 36 / 44 px。
 * 圆角随尺寸递增，避免小尺寸出现过尖的 4px 圆角（这是「廉价感」的常见来源）。
 */
const SIZE_CLASSES: Record<"xs" | "sm" | "md" | "lg", string> = {
  xs: "h-4 w-4 rounded-[5px]",
  sm: "h-6 w-6 rounded-[7px]",
  md: "h-9 w-9 rounded-[10px]",
  lg: "h-11 w-11 rounded-[12px]",
};

export const ToolBrandIcon = React.memo(function ToolBrandIcon({
  toolId,
  adapters,
  size = "md",
  className = "",
  decorative = true,
}: {
  toolId: string;
  adapters?: AdapterManifest[];
  size?: "xs" | "sm" | "md" | "lg";
  className?: string;
  decorative?: boolean;
}) {
  // 订阅插件目录：安装/启停外部插件后图标与品牌信息同步刷新。
  usePluginCatalog();
  const meta = resolveToolBrandMeta(toolId, adapters);
  const sizeClass = SIZE_CLASSES[size];
  const [iconFailed, setIconFailed] = useState(false);
  const iconSrc = meta.icon;

  useEffect(() => {
    setIconFailed(false);
  }, [iconSrc]);

  // 自定义 API 厂商可以上传图标：优先渲染上传的图，缺失或加载失败时再退回
  // 预设字形 / 首字母标（旧实现无条件短路，导致 icon 字段存了却永远不显示）
  if (isApiProviderToolId(toolId) && (!iconSrc || iconFailed)) {
    return <ApiProviderIconByToolId toolId={toolId} size={size} className={className} />;
  }

  if (!iconSrc || iconFailed) {
    const FallbackIcon = Layers;
    return (
      <div
        aria-hidden={decorative || undefined}
        className={`inline-flex shrink-0 items-center justify-center bg-zinc-100 text-zinc-500 ring-1 ring-black/6 dark:bg-zinc-800/80 dark:text-zinc-400 dark:ring-white/10 ${sizeClass} ${className}`}
      >
        <FallbackIcon
          className={size === "xs" ? "h-2.5 w-2.5" : size === "sm" ? "h-3.5 w-3.5" : "h-4 w-4"}
          aria-hidden="true"
        />
      </div>
    );
  }

  return (
    <div
      aria-hidden={decorative || undefined}
      className={`inline-flex shrink-0 items-center justify-center overflow-hidden bg-white shadow-xs ring-1 ring-black/8 dark:bg-zinc-900 dark:ring-white/12 ${sizeClass} ${className}`}
    >
      <img
        src={iconSrc}
        alt={decorative ? "" : meta.name}
        className="h-full w-full object-cover select-none"
        draggable={false}
        onError={() => setIconFailed(true)}
      />
    </div>
  );
});

export function QwitchLogo({
  size = "md",
  bare = false,
}: {
  size?: "sm" | "md";
  /** 去掉白色底板/描边，仅保留 Q 字形，用于折叠图标栏等需要与线性图标统一的场景 */
  bare?: boolean;
}) {
  // React useId 默认包含冒号（:r0:），作为 SVG url(#id) 引用时部分 WebKit 版本会解析失败
  const uid = useId().replace(/:/g, "");
  const bgId = `${uid}-qwBg`;
  const inkId = `${uid}-qwInk`;
  const emeraldId = `${uid}-qwEmerald`;
  const box = size === "sm" ? "h-5 w-5 rounded-[6px]" : "h-8 w-8 rounded-xl";
  const bareBox = size === "sm" ? "h-5 w-5" : "h-7 w-7";
  return (
    <div
      className={
        bare
          ? `inline-flex shrink-0 items-center justify-center ${bareBox}`
          : `inline-flex shrink-0 items-center justify-center overflow-hidden bg-[#F8FAFC] shadow-xs ring-1 ring-black/10 dark:ring-white/15 ${box}`
      }
      aria-hidden="true"
    >
      <svg viewBox="0 0 1024 1024" className="h-full w-full">
        <defs>
          <linearGradient id={bgId} x1="0%" y1="0%" x2="0%" y2="100%">
            <stop offset="0%" stopColor="#FFFFFF" />
            <stop offset="100%" stopColor="#EDF1F5" />
          </linearGradient>
          <linearGradient id={inkId} x1="0%" y1="0%" x2="100%" y2="100%">
            <stop offset="0%" stopColor="#1E242E" />
            <stop offset="100%" stopColor="#0F1319" />
          </linearGradient>
          <linearGradient id={emeraldId} x1="15%" y1="10%" x2="85%" y2="90%">
            <stop offset="0%" stopColor="#10B981" />
            <stop offset="100%" stopColor="#059669" />
          </linearGradient>
        </defs>
        {!bare && <rect width="1024" height="1024" fill={`url(#${bgId})`} />}
        <path
          fill={`url(#${inkId})`}
          d="M 673.06 262.94 A 290.00 290.00 0 0 0 262.94 673.06 L 354.86 581.14 A 160.00 160.00 0 0 1 581.14 354.86 Z"
        />
        <path
          fill={`url(#${emeraldId})`}
          d="M 735.06 324.94 A 290.00 290.00 0 0 1 820.00 530.00 L 820.00 786.00 Q 820.00 820.00 786.00 820.00 L 530.00 820.00 A 290.00 290.00 0 0 1 324.94 735.06 L 416.86 643.14 A 160.00 160.00 0 0 0 643.14 416.86 Z"
        />
      </svg>
    </div>
  );
}
