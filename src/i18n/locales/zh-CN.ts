// 词典按域拆分后的汇总入口：新增域文件必须在这里登记，否则文案不生效。
import { commonMessages } from "./zh-CN/common";
import { ledgerMessages } from "./zh-CN/ledger";
import { batchMessages } from "./zh-CN/batch";
import { updateMessages } from "./zh-CN/update";
import { cardMessages } from "./zh-CN/card";
import { claimMessages } from "./zh-CN/claim";
import { drawerMessages } from "./zh-CN/drawer";
import { dashboardMessages } from "./zh-CN/dashboard";
import { trayMessages } from "./zh-CN/tray";
import { settingsMessages } from "./zh-CN/settings";
import { pluginsMessages } from "./zh-CN/plugins";
import { simMessages } from "./zh-CN/sim";
import { importMessages } from "./zh-CN/import";
import { logsMessages } from "./zh-CN/logs";
import { routingMessages } from "./zh-CN/routing";
import { apiMessages } from "./zh-CN/api";
import { agentsMessages } from "./zh-CN/agents";
import { toastMessages } from "./zh-CN/toast";
import { poolMessages } from "./zh-CN/pool";
import { toolsMessages } from "./zh-CN/tools";
import { errMessages } from "./zh-CN/err";
import { logMessages } from "./zh-CN/log";
import { backupMessages } from "./zh-CN/backup";
import { usageMessages } from "./zh-CN/usage";
import { onboardingMessages } from "./zh-CN/onboarding";
import { miscMessages } from "./zh-CN/misc";
import { compatMessages } from "./zh-CN/compat";
import { cockpitMessages } from "./zh-CN/cockpit";

export const zhCN = {
  ...commonMessages,
  ...ledgerMessages,
  ...batchMessages,
  ...updateMessages,
  ...cardMessages,
  ...claimMessages,
  ...drawerMessages,
  ...dashboardMessages,
  ...trayMessages,
  ...settingsMessages,
  ...pluginsMessages,
  ...simMessages,
  ...importMessages,
  ...logsMessages,
  ...routingMessages,
  ...apiMessages,
  ...agentsMessages,
  ...toastMessages,
  ...poolMessages,
  ...toolsMessages,
  ...errMessages,
  ...logMessages,
  ...backupMessages,
  ...usageMessages,
  ...onboardingMessages,
  ...miscMessages,
  ...compatMessages,
  ...cockpitMessages,
} as const;

export type MessageKey = keyof typeof zhCN;
export type MessageDictionary = Record<MessageKey, string>;
