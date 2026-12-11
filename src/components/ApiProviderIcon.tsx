import React, { useEffect, useState } from "react";
import { useOptionalQwitch } from "../context/QwitchContext";

const SIZE_CLASSES: Record<"xs" | "sm" | "md" | "lg", string> = {
  xs: "h-4 w-4 rounded-inner",
  sm: "h-6 w-6 rounded-inner",
  md: "h-8 w-8 rounded-control",
  lg: "h-10 w-10 rounded-control",
};

const IMG_PADDING_CLASSES: Record<"xs" | "sm" | "md" | "lg", string> = {
  xs: "p-[2px]",
  sm: "p-[3px]",
  md: "p-[4px]",
  lg: "p-[5px]",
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

interface ProviderBrandIconSpec {
  src: string;
  /** 单色黑标（currentColor / #000），暗色模式下反色保持对比度 */
  monochrome?: boolean;
  /** 浅亮色标（如 OpenRouter 荧光绿），统一使用深色底板保证明暗主题均清晰 */
  darkTile?: boolean;
}

const PRESET_BRAND_ICONS: Record<string, ProviderBrandIconSpec> = {
  // 国内官方
  deepseek: { src: "/icons/providers/deepseek-color.svg" },
  dashscope: { src: "/icons/providers/bailian-color.svg" },
  zhipu: { src: "/icons/providers/zhipu-color.svg" },
  volcengine: { src: "/icons/providers/volcengine-color.svg" },
  moonshot: { src: "/icons/providers/kimi-color.svg" },
  minimax_api: { src: "/icons/providers/minimax-color.svg" },
  hunyuan: { src: "/icons/providers/hunyuan-color.svg" },
  qianfan: { src: "/icons/providers/baiducloud-color.svg" },
  stepfun: { src: "/icons/providers/stepfun-color.svg" },

  // Coding Plan
  zhipu_coding: { src: "/icons/providers/zhipu-color.svg" },
  dashscope_coding: { src: "/icons/providers/bailian-color.svg" },
  kimi_coding: { src: "/icons/providers/kimi-color.svg" },
  volcengine_coding: { src: "/icons/providers/volcengine-color.svg" },
  deepseek_anthropic: { src: "/icons/providers/deepseek-color.svg" },

  // 国际官方
  openai: { src: "/icons/providers/openai.svg", monochrome: true },
  anthropic: { src: "/icons/providers/anthropic.svg", monochrome: true },
  gemini: { src: "/icons/providers/gemini-color.svg" },
  xai: { src: "/icons/providers/xai.svg", monochrome: true },
  groq: { src: "/icons/providers/groq.svg", monochrome: true },
  mistral: { src: "/icons/providers/mistral-color.svg" },
  github_models: { src: "/icons/providers/github.svg", monochrome: true },
  azure_openai: { src: "/icons/providers/azure-color.svg" },
  together: { src: "/icons/providers/together-color.svg" },
  fireworks: { src: "/icons/providers/fireworks-color.svg" },
  cerebras: { src: "/icons/providers/cerebras-color.svg" },
  nvidia_nim: { src: "/icons/providers/nvidia-color.svg" },
  perplexity: { src: "/icons/providers/perplexity-color.svg" },
  z_ai: { src: "/icons/providers/zai.svg", monochrome: true },
  minimax_global: { src: "/icons/providers/minimax-color.svg" },
  moonshot_global: { src: "/icons/providers/kimi-color.svg" },
  dashscope_intl: { src: "/icons/providers/bailian-color.svg" },
  deepinfra: { src: "/icons/providers/deepinfra-color.svg" },
  sambanova: { src: "/icons/providers/sambanova-color.svg" },
  huggingface: { src: "/icons/providers/huggingface-color.svg" },

  // 聚合与中转
  openrouter: { src: "/icons/providers/openrouter-color.svg", darkTile: true },
  siliconflow: { src: "/icons/providers/siliconcloud-color.svg" },
  new_api: { src: "/icons/providers/newapi-color.svg" },
  ai302: { src: "/icons/providers/ai302-color.svg" },

  // 本地运行时
  ollama: { src: "/icons/providers/ollama.svg", monochrome: true },
  lmstudio: { src: "/icons/providers/lmstudio.svg", monochrome: true },
  vllm: { src: "/icons/providers/vllm-color.svg" },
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

function renderFallbackGlyph(presetId: string | undefined, glyphClass: string): React.ReactNode {
  if (presetId === "litellm") {
    return (
      <svg
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
        className={glyphClass}
        aria-hidden="true"
      >
        <polyline points="5 7 10 12 5 17" />
        <line x1="12" y1="17" x2="19" y2="17" />
      </svg>
    );
  }
  return null;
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
  const brandSpec = presetId ? PRESET_BRAND_ICONS[presetId] : undefined;
  const [imgFailed, setImgFailed] = useState(false);

  useEffect(() => {
    setImgFailed(false);
  }, [brandSpec?.src]);

  if (brandSpec && !imgFailed) {
    const tileClass = brandSpec.darkTile
      ? "bg-zinc-900 ring-1 ring-black/15 dark:bg-zinc-900 dark:ring-white/15"
      : "bg-white ring-1 ring-black/8 dark:bg-zinc-900 dark:ring-white/12";

    return (
      <div
        aria-hidden="true"
        className={`inline-flex shrink-0 items-center justify-center overflow-hidden select-none shadow-2xs ${SIZE_CLASSES[size]} ${IMG_PADDING_CLASSES[size]} ${tileClass} ${className}`}
      >
        <img
          src={brandSpec.src}
          alt=""
          draggable={false}
          onError={() => setImgFailed(true)}
          className={`h-full w-full object-contain ${brandSpec.monochrome ? "dark:invert" : ""}`}
        />
      </div>
    );
  }

  const color = accentColor || "#4d6bfe";
  const glyph = renderFallbackGlyph(presetId, GLYPH_CLASSES[size]);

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
