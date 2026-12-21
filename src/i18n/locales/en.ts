// 词典按域拆分后的汇总入口：新增域文件必须在这里登记，否则文案不生效。
import type { MessageDictionary } from "./zh-CN";

import { commonMessages } from "./en/common";
import { ledgerMessages } from "./en/ledger";
import { batchMessages } from "./en/batch";
import { updateMessages } from "./en/update";
import { cardMessages } from "./en/card";
import { claimMessages } from "./en/claim";
import { drawerMessages } from "./en/drawer";
import { dashboardMessages } from "./en/dashboard";
import { trayMessages } from "./en/tray";
import { settingsMessages } from "./en/settings";
import { pluginsMessages } from "./en/plugins";
import { simMessages } from "./en/sim";
import { importMessages } from "./en/import";
import { logsMessages } from "./en/logs";
import { routingMessages } from "./en/routing";
import { apiMessages } from "./en/api";
import { agentsMessages } from "./en/agents";
import { toastMessages } from "./en/toast";
import { poolMessages } from "./en/pool";
import { toolsMessages } from "./en/tools";
import { errMessages } from "./en/err";
import { logMessages } from "./en/log";
import { backupMessages } from "./en/backup";
import { usageMessages } from "./en/usage";
import { onboardingMessages } from "./en/onboarding";
import { miscMessages } from "./en/misc";
import { compatMessages } from "./en/compat";
import { cockpitMessages } from "./en/cockpit";

// 显式标注 MessageDictionary：键缺失/多余仍由类型系统兜底。
export const en: MessageDictionary = {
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
};
