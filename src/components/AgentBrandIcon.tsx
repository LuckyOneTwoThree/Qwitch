import React, { useState } from "react";
import { KeyRound, TerminalSquare } from "lucide-react";
import { getPluginById, usePluginCatalog } from "../domain/pluginCatalog";
import type { TargetAgentId } from "../types/pool";
import { ToolBrandIcon } from "./ToolBrandIcon";

const SIZE_CLASSES: Record<"xs" | "sm" | "md" | "lg", string> = {
  xs: "h-4 w-4 rounded-[5px]",
  sm: "h-6 w-6 rounded-[7px]",
  md: "h-9 w-9 rounded-[10px]",
  lg: "h-11 w-11 rounded-[12px]",
};

export type AgentIconKind = TargetAgentId | "custom_endpoint";

/** 有 manifest 图标的 Agent 使用透明底板，避免图标外再套一层灰底。 */
const ICON_SURFACE_STYLE =
  "bg-transparent ring-1 ring-black/10 shadow-2xs dark:ring-white/12";
const DEFAULT_AGENT_SURFACE_STYLE =
  "bg-zinc-100 text-zinc-700 ring-1 ring-black/8 shadow-2xs dark:bg-zinc-800 dark:text-zinc-300 dark:ring-white/12";

export const AgentBrandIcon = React.memo(function AgentBrandIcon({
  agentId,
  size = "md",
  className = "",
  decorative = true,
}: {
  agentId: AgentIconKind;
  size?: "xs" | "sm" | "md" | "lg";
  className?: string;
  decorative?: boolean;
}) {
  // 内置/外部 Agent 的图标统一由 ingress manifest 下发，本地不再维护图标表。
  usePluginCatalog();
  const [failedSrc, setFailedSrc] = useState<string | null>(null);
  const boxClass = SIZE_CLASSES[size];
  const src = getPluginById(agentId)?.brand?.icon;
  const showImage = Boolean(src && src !== failedSrc);
  const surfaceClass = showImage ? ICON_SURFACE_STYLE : DEFAULT_AGENT_SURFACE_STYLE;

  const renderMark = () => {
    if (showImage && src) {
      return (
        <img
          src={src}
          alt=""
          className="h-full w-full object-contain"
          draggable={false}
          onError={() => setFailedSrc(src)}
        />
      );
    }
    return <TerminalSquare className="h-1/2 w-1/2" aria-hidden="true" />;
  };

  return (
    <div
      aria-hidden={decorative || undefined}
      className={`inline-flex shrink-0 items-center justify-center overflow-hidden ${boxClass} ${surfaceClass} ${className}`}
    >
      {renderMark()}
    </div>
  );
});

import { isApiProviderToolId } from "../types/apiProvider";
import { ApiProviderIconByToolId } from "./ApiProviderIcon";

export const UpstreamMemberIcon = React.memo(function UpstreamMemberIcon({
  toolId,
  size = "sm",
  className = "",
}: {
  toolId: string;
  size?: "xs" | "sm" | "md" | "lg";
  className?: string;
}) {
  if (isApiProviderToolId(toolId)) {
    return <ApiProviderIconByToolId toolId={toolId} size={size} className={className} />;
  }
  if (toolId === "custom_api_key") {
    const boxClass = SIZE_CLASSES[size];
    const iconSize =
      size === "xs"
        ? "h-2.5 w-2.5"
        : size === "sm"
          ? "h-3.5 w-3.5"
          : size === "md"
            ? "h-4 w-4"
            : "h-5 w-5";
    return (
      <div
        aria-hidden="true"
        className={`inline-flex shrink-0 items-center justify-center bg-zinc-100 text-zinc-700 ring-1 ring-black/8 dark:bg-zinc-800 dark:text-zinc-200 dark:ring-white/12 ${boxClass} ${className}`}
      >
        <KeyRound className={iconSize} aria-hidden="true" />
      </div>
    );
  }
  return <ToolBrandIcon toolId={toolId} size={size} className={className} decorative />;
});
