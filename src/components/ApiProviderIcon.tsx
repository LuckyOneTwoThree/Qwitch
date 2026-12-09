import React from "react";
import { useOptionalQwitch } from "../context/QwitchContext";

const SIZE_CLASSES: Record<"xs" | "sm" | "md" | "lg", string> = {
  xs: "h-4 w-4 rounded-inner",
  sm: "h-6 w-6 rounded-inner",
  md: "h-8 w-8 rounded-control",
  lg: "h-10 w-10 rounded-control",
};

const GLYPH_CLASSES: Record<"xs" | "sm" | "md" | "lg", string> = {
  xs: "h-2.5 w-2.5",
  sm: "h-3.5 w-3.5",
  md: "h-4 w-4",
  lg: "h-5 w-5",
};

const MONOGRAM_TEXT_CLASSES: Record<"xs" | "sm" | "md" | "lg", string> = {
  xs: "text-label-xs leading-none font-bold",
  sm: "text-label-xs leading-none font-bold",
  md: "text-xs leading-none font-bold",
  lg: "text-sm leading-none font-bold",
};

function getMonogram(name?: string): string {
  const cleaned = (name ?? "").trim();
  if (!cleaned) return "AI";
  const first = cleaned[0];
  if (/[\u4e00-\u9fff]/.test(first)) {
    return first;
  }
  const words = cleaned.split(/[\s\-_/]+/).filter(Boolean);
  if (words.length >= 2) {
    return `${words[0][0]}${words[1][0]}`.toUpperCase();
  }
  return cleaned.slice(0, 2).toUpperCase();
}

function renderPresetGlyph(presetId: string | undefined, glyphClass: string): React.ReactNode {
  switch (presetId) {
    case "openai":
    case "azure_openai":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" className={glyphClass} aria-hidden="true">
          <path d="M12 3l7 4v10l-7 4-7-4V7l7-4z" />
          <circle cx="12" cy="12" r="2.5" />
        </svg>
      );
    case "anthropic":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" className={glyphClass} aria-hidden="true">
          <path d="M14.5 5l5 14" />
          <path d="M9.5 5l-5 14" />
          <path d="M7 14h6" />
        </svg>
      );
    case "deepseek":
    case "deepseek_anthropic":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" className={glyphClass} aria-hidden="true">
          <path d="M3 14c3-5 7-7 11-7 3 0 5 1.5 7 4-2.5 4.5-6.5 7-11 7-3 0-5.5-1.5-7-4z" />
          <circle cx="15.5" cy="11.5" r="1" fill="currentColor" stroke="none" />
        </svg>
      );
    case "gemini":
      return (
        <svg viewBox="0 0 24 24" fill="currentColor" className={glyphClass} aria-hidden="true">
          <path d="M12 2c1.2 5.4 4.6 8.8 10 10-5.4 1.2-8.8 4.6-10 10-1.2-5.4-4.6-8.8-10-10 5.4-1.2 8.8-4.6 10-10z" />
        </svg>
      );
    case "xai":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" className={glyphClass} aria-hidden="true">
          <path d="M5 5l14 14" />
          <path d="M19 5L5 19" />
        </svg>
      );
    case "groq":
    case "cerebras":
    case "fireworks":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" className={glyphClass} aria-hidden="true">
          <path d="M13 2L4.5 13.5H12L11 22l8.5-11.5H12L13 2z" />
        </svg>
      );
    case "mistral":
      return (
        <svg viewBox="0 0 24 24" fill="currentColor" className={glyphClass} aria-hidden="true">
          <rect x="3" y="5" width="4" height="14" rx="1" />
          <rect x="10" y="9" width="4" height="10" rx="1" />
          <rect x="17" y="5" width="4" height="14" rx="1" />
        </svg>
      );
    case "dashscope":
    case "dashscope_coding":
    case "dashscope_intl":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" className={glyphClass} aria-hidden="true">
          <path d="M12 3l8 9-8 9-8-9 8-9z" />
          <path d="M12 8v8" />
        </svg>
      );
    case "zhipu":
    case "zhipu_coding":
    case "z_ai":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" className={glyphClass} aria-hidden="true">
          <path d="M6 6h12L6 18h12" />
        </svg>
      );
    case "volcengine":
    case "volcengine_coding":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" className={glyphClass} aria-hidden="true">
          <path d="M3 19L10.5 5 15 13l2.5-4L21 19H3z" />
        </svg>
      );
    case "moonshot":
    case "kimi_coding":
    case "moonshot_global":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" className={glyphClass} aria-hidden="true">
          <path d="M20 14.5A8.5 8.5 0 0 1 9.5 4a8.5 8.5 0 1 0 10.5 10.5z" />
        </svg>
      );
    case "minimax_api":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" className={glyphClass} aria-hidden="true">
          <path d="M4 15V9" />
          <path d="M9.5 18V6" />
          <path d="M14.5 16V8" />
          <path d="M20 14v-4" />
        </svg>
      );
    case "hunyuan":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" className={glyphClass} aria-hidden="true">
          <path d="M18.178 8c5.096 0 5.096 8 0 8-5.095 0-7.133-8-12.739-8-4.585 0-4.585 8 0 8 5.606 0 7.644-8 12.74-8z" />
        </svg>
      );
    case "openrouter":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" className={glyphClass} aria-hidden="true">
          <circle cx="5" cy="12" r="2.2" />
          <circle cx="19" cy="6" r="2.2" />
          <circle cx="19" cy="18" r="2.2" />
          <path d="M7.2 12h4.3l5.3-5.2" />
          <path d="M11.5 12l5.3 5.2" />
        </svg>
      );
    case "siliconflow":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" className={glyphClass} aria-hidden="true">
          <path d="M3 8c3-2 6 2 9 0s6-2 9 0" />
          <path d="M3 13c3-2 6 2 9 0s6-2 9 0" />
          <path d="M3 18c3-2 6 2 9 0s6-2 9 0" />
        </svg>
      );
    case "ollama":
    case "lmstudio":
    case "vllm":
    case "litellm":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" className={glyphClass} aria-hidden="true">
          <polyline points="5 7 10 12 5 17" />
          <line x1="12" y1="17" x2="19" y2="17" />
        </svg>
      );
    case "github_models":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" className={glyphClass} aria-hidden="true">
          <circle cx="7" cy="6" r="2.2" />
          <circle cx="7" cy="18" r="2.2" />
          <circle cx="17" cy="9" r="2.2" />
          <path d="M7 8.2v7.6" />
          <path d="M7 14c0-3 10-1.5 10-2.8" />
        </svg>
      );
    case "nvidia_nim":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" className={glyphClass} aria-hidden="true">
          <path d="M2 12s4-6 10-6 10 6 10 6-4 6-10 6-10-6-10-6z" />
          <circle cx="12" cy="12" r="2.5" />
        </svg>
      );
    case "perplexity":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" className={glyphClass} aria-hidden="true">
          <circle cx="12" cy="12" r="8" />
          <path d="M12 4v16" />
          <path d="M4 12h16" />
        </svg>
      );
    case "together":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" className={glyphClass} aria-hidden="true">
          <circle cx="9.5" cy="12" r="5" />
          <circle cx="14.5" cy="12" r="5" />
        </svg>
      );
    case "qianfan":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" className={glyphClass} aria-hidden="true">
          <path d="M5 17h14" />
          <path d="M7 17L13 5l5 12" />
        </svg>
      );
    case "stepfun":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" className={glyphClass} aria-hidden="true">
          <path d="M4 18h5v-5h5V8h6" />
        </svg>
      );
    case "ai302":
    case "new_api":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" className={glyphClass} aria-hidden="true">
          <path d="M12 3l8 4.5-8 4.5-8-4.5L12 3z" />
          <path d="M4 12.5l8 4.5 8-4.5" />
          <path d="M4 17l8 4 8-4" />
        </svg>
      );
    default:
      return null;
  }
}

export const ApiProviderIcon = React.memo(function ApiProviderIcon({
  presetId,
  name,
  accentColor = "#4d6bfe",
  size = "sm",
  className = "",
}: {
  presetId?: string;
  name?: string;
  accentColor?: string;
  size?: "xs" | "sm" | "md" | "lg";
  className?: string;
}) {
  const color = accentColor || "#4d6bfe";
  const glyph = renderPresetGlyph(presetId, GLYPH_CLASSES[size]);

  return (
    <div
      aria-hidden="true"
      className={`inline-flex shrink-0 items-center justify-center select-none ${SIZE_CLASSES[size]} ${className}`}
      style={{
        color,
        backgroundColor: `color-mix(in oklab, ${color} 14%, transparent)`,
        boxShadow: `inset 0 0 0 1px color-mix(in oklab, ${color} 28%, transparent)`,
      }}
    >
      {glyph ?? (
        <span className={MONOGRAM_TEXT_CLASSES[size]}>{getMonogram(name)}</span>
      )}
    </div>
  );
});

export const ApiProviderIconByToolId = React.memo(function ApiProviderIconByToolId({
  toolId,
  size = "sm",
  className = "",
}: {
  toolId: string;
  size?: "xs" | "sm" | "md" | "lg";
  className?: string;
}) {
  const ctx = useOptionalQwitch();
  const provider = ctx?.apiProviders?.find((p) => p.id === toolId);
  return (
    <ApiProviderIcon
      presetId={provider?.presetId}
      name={provider?.name ?? toolId}
      accentColor={provider?.accentColor}
      size={size}
      className={className}
    />
  );
});
