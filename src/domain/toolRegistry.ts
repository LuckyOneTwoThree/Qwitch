import { t } from "../i18n";
import type { AdapterManifest, ToolId } from "../types/qwitch";

export interface ToolBrandMeta {
  id: string;
  name: string;
  shortTagline: string;
  tagline: string;
  icon?: string;
  accentDot: string;
  badgeClass: string;
  softBgClass: string;
}

export const TOOL_BRAND_META: Record<string, ToolBrandMeta> = {
  trae: {
    id: "trae",
    name: "Trae",
    get shortTagline() { return t("tools.trae.short"); },
    get tagline() { return t("tools.trae.tagline"); },
    icon: "/icons/trae-cn.svg",
    accentDot: "bg-emerald-500",
    badgeClass:
      "border-emerald-500/20 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300",
    softBgClass: "bg-emerald-500/8",
  },
  trae_cn: {
    id: "trae_cn",
    name: "Trae CN",
    get shortTagline() { return t("tools.traeCn.short"); },
    get tagline() { return t("tools.traeCn.tagline"); },
    icon: "/icons/trae-cn.svg",
    accentDot: "bg-emerald-500",
    badgeClass:
      "border-emerald-500/20 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300",
    softBgClass: "bg-emerald-500/8",
  },
  workbuddy: {
    id: "workbuddy",
    name: "WorkBuddy",
    get shortTagline() { return t("tools.workbuddy.short"); },
    get tagline() { return t("tools.workbuddy.tagline"); },
    icon: "/icons/workbuddy.svg",
    accentDot: "bg-teal-500",
    badgeClass:
      "border-teal-500/20 bg-teal-500/10 text-teal-700 dark:text-teal-300",
    softBgClass: "bg-teal-500/8",
  },
  qoder: {
    id: "qoder",
    name: "Qoder",
    get shortTagline() { return t("tools.qoder.short"); },
    get tagline() { return t("tools.qoder.tagline"); },
    icon: "/icons/qoder-cn.svg",
    accentDot: "bg-amber-500",
    badgeClass:
      "border-amber-500/20 bg-amber-500/10 text-amber-700 dark:text-amber-300",
    softBgClass: "bg-amber-500/8",
  },
  qoder_cn: {
    id: "qoder_cn",
    name: "Qoder CN",
    get shortTagline() { return t("tools.qoderCn.short"); },
    get tagline() { return t("tools.qoderCn.tagline"); },
    icon: "/icons/qoder-cn.svg",
    accentDot: "bg-amber-500",
    badgeClass:
      "border-amber-500/20 bg-amber-500/10 text-amber-700 dark:text-amber-300",
    softBgClass: "bg-amber-500/8",
  },
  minimax_code_cn: {
    id: "minimax_code_cn",
    name: "MiniMax Code CN",
    get shortTagline() { return t("tools.minimaxCodeCn.short"); },
    get tagline() { return t("tools.minimaxCodeCn.tagline"); },
    icon: "/icons/minimax-code.png?v=2",
    accentDot: "bg-sky-500",
    badgeClass:
      "border-sky-500/20 bg-sky-500/10 text-sky-700 dark:text-sky-300",
    softBgClass: "bg-sky-500/8",
  },
  lobsterai: {
    id: "lobsterai",
    name: "LobsterAI",
    get shortTagline() { return t("tools.lobsterai.short"); },
    get tagline() { return t("tools.lobsterai.tagline"); },
    icon: "/icons/lobsterai.png",
    accentDot: "bg-rose-500",
    badgeClass:
      "border-rose-500/20 bg-rose-500/10 text-rose-700 dark:text-rose-300",
    softBgClass: "bg-rose-500/8",
  },
  doubaowork: {
    id: "doubaowork",
    get name() { return t("tools.doubaowork.name"); },
    get shortTagline() { return t("tools.doubaowork.short"); },
    get tagline() { return t("tools.doubaowork.tagline"); },
    icon: "/icons/doubaowork.png",
    accentDot: "bg-indigo-500",
    badgeClass:
      "border-indigo-500/20 bg-indigo-500/10 text-indigo-700 dark:text-indigo-300",
    softBgClass: "bg-indigo-500/8",
  },
  codearts: {
    id: "codearts",
    get name() { return t("tools.codearts.name"); },
    get shortTagline() { return t("tools.codearts.short"); },
    get tagline() { return t("tools.codearts.tagline"); },
    icon: "/icons/codearts.svg",
    accentDot: "bg-red-500",
    badgeClass:
      "border-red-500/20 bg-red-500/10 text-red-700 dark:text-red-300",
    softBgClass: "bg-red-500/8",
  },
};

export const BUILTIN_TOOL_ORDER: ToolId[] = [
  "trae_cn",
  "workbuddy",
  "qoder_cn",
  "minimax_code_cn",
  "lobsterai",
  "doubaowork",
  "codearts",
];

export function getToolBrandMeta(
  toolId: string,
  adapters?: AdapterManifest[]
): ToolBrandMeta {
  const builtin = TOOL_BRAND_META[toolId];
  if (builtin) return builtin;

  const adapter = adapters?.find((a) => a.id === toolId);
  return {
    id: toolId,
    name: adapter?.name ?? toolId,
    shortTagline: adapter?.isBuiltin ? t("tools.generic.builtinShort") : t("tools.generic.externalShort"),
    tagline: adapter?.isBuiltin ? t("tools.generic.builtinTagline") : t("tools.generic.externalTagline"),
    accentDot: "bg-zinc-500",
    badgeClass:
      "border-zinc-500/20 bg-zinc-500/10 text-zinc-700 dark:text-zinc-300",
    softBgClass: "bg-zinc-500/8",
  };
}

export interface VisibleToolEntry {
  id: ToolId;
  name: string;
  shortTagline: string;
  tagline: string;
  isBuiltin: boolean;
}

export function getVisibleTools(
  adapters: AdapterManifest[],
  _locale?: string
): VisibleToolEntry[] {
  void _locale;
  const byId = new Map<string, AdapterManifest>();
  for (const ad of adapters) {
    byId.set(ad.id, ad);
  }

  const orderedIds: string[] = [];
  for (const id of BUILTIN_TOOL_ORDER) {
    if (byId.has(id) || adapters.length === 0) {
      orderedIds.push(id);
    }
  }
  for (const ad of adapters) {
    if (!orderedIds.includes(ad.id)) {
      orderedIds.push(ad.id);
    }
  }

  return orderedIds.map((id) => {
    const meta = getToolBrandMeta(id, adapters);
    const ad = byId.get(id);
    const hasBuiltinMeta = Boolean(TOOL_BRAND_META[id]);
    return {
      id,
      name: hasBuiltinMeta ? meta.name : (ad?.name ?? meta.name),
      shortTagline: meta.shortTagline,
      tagline: meta.tagline,
      isBuiltin: ad?.isBuiltin ?? true,
    };
  });
}

export function getAgentDisplayName(agentId: string, fallbackName: string): string {
  if (agentId === "claude_desktop") return t("agents.name.claudeDesktop");
  if (agentId === "codex_desktop") return t("agents.name.codexDesktop");
  return fallbackName;
}
