import type { AccountSummary, ActionLogItem, ToolId } from "../../types/qwitch";
import type { ClientRunningState } from "../../domain/clientStatus";
import { t } from "../../i18n";

export type NavSection =
  | "all"
  | "api_assets"
  | "pools"
  | "agents"
  | "routing"
  | "logs"
  | "settings"
  | ToolId;
/**
 * 账号主视图的三种排布：
 * - ledger  ：水位台账（默认，行 × 列，可排序可多选）
 * - grouped ：按工具分组的卡片墙（保留给需要富信息的场景）
 * - flat    ：不分组的卡片平铺
 */
export type AllViewMode = "ledger" | "grouped" | "flat";

/** 分组视图里的一个工具模块（含该模块下的账号与运行态）。 */
export interface AccountGroup {
  id: string;
  name: string;
  accounts: AccountSummary[];
  activeAccount: AccountSummary | undefined;
  isRunning: boolean;
  runningState: ClientRunningState;
}
export type LogActionFilter = "all" | ActionLogItem["actionType"];
export type LogResultFilter = "all" | ActionLogItem["resultStatus"];

export interface ConfirmLogAction {
  label: string;
  detail: string;
  danger?: boolean;
  run: () => Promise<boolean | void>;
}

export interface LogDayGroup {
  day: string;
  items: ActionLogItem[];
}

export const ACTION_TYPE_META: Record<
  ActionLogItem["actionType"],
  { style: string }
> = {
  claim: {
    style: "bg-sky-500/12 text-sky-800 dark:text-sky-300",
  },
  query: {
    style: "bg-zinc-100 text-zinc-700 dark:bg-zinc-800 dark:text-zinc-300",
  },
  switch: {
    style: "bg-indigo-500/12 text-indigo-800 dark:text-indigo-300",
  },
  /*
   * 颜色是语义位，不能重复占用：
   * emerald 已经是「成功」的专用色（.badge-success / .tone-success），
   * 若「导入账号」也用 emerald，一次成功的账号管理与一条成功日志
   * 在屏幕上就分不出来了。这里改用 violet——不与
   * success(emerald) / warn(amber) / danger(rose) / info(sky) 冲突，
   * 也不抢占品牌色。
   */
  import: {
    style: "bg-violet-500/12 text-violet-800 dark:text-violet-300",
  },
  keepalive: {
    style: "bg-teal-500/12 text-teal-800 dark:text-teal-300",
  },
};

export function getActionTypeLabel(actionType: ActionLogItem["actionType"]): string {
  switch (actionType) {
    case "claim":
      return t("logs.action.claim");
    case "query":
      return t("logs.action.query");
    case "switch":
      return t("logs.action.switch");
    case "import":
      return t("logs.action.import");
    case "keepalive":
      return t("logs.action.keepalive");
    default:
      return actionType || "-";
  }
}

export const formatLogDayLabel = (iso: string) => {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return t("logs.dayUnknown");
  const now = new Date();
  const toKey = (d: Date) =>
    `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
  const key = toKey(date);
  if (key === toKey(now)) return t("logs.dayToday");
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  if (key === toKey(yesterday)) return t("logs.dayYesterday");
  return key;
};
