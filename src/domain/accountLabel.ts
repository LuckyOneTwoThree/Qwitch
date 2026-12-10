import type { MessageKey } from "../i18n";
import type { AccountSummary, AdapterManifest } from "../types/qwitch";
import { getToolBrandMeta } from "./toolRegistry";

type Translate = (key: MessageKey, vars?: Record<string, string | number>) => string;

/**
 * 账号展示名：结构化自动标签优先按当前语种渲染；自定义备注/历史数据保持原文。
 * 历史 `"{tool_id} 账号"` 兜底串也在这里兼容，避免旧库升级后短暂显示中文。
 */
export function accountDisplayLabel(
  account: Pick<AccountSummary, "label" | "labelKey" | "labelParams" | "toolId">,
  t: Translate,
  adapters?: AdapterManifest[]
): string {
  if (account.labelKey === "account.autoLabel") {
    let toolId = account.toolId;
    try {
      const params = JSON.parse(account.labelParams ?? "{}") as { tool?: string };
      if (params.tool) toolId = params.tool;
    } catch {
      /* keep toolId */
    }
    return t("account.autoLabel", {
      tool: getToolBrandMeta(toolId, adapters).name,
    });
  }

  const suffix = " 账号";
  if (account.label.endsWith(suffix)) {
    const prefix = account.label.slice(0, -suffix.length);
    if (prefix === account.toolId) {
      return t("account.autoLabel", {
        tool: getToolBrandMeta(account.toolId, adapters).name,
      });
    }
  }
  return account.label;
}
