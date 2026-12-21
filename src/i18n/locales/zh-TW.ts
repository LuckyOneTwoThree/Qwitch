// 词典按域拆分后的汇总入口：新增域文件必须在这里登记，否则文案不生效。
import type { MessageDictionary } from "./zh-CN";

import { commonMessages } from "./zh-TW/common";
import { ledgerMessages } from "./zh-TW/ledger";
import { batchMessages } from "./zh-TW/batch";
import { updateMessages } from "./zh-TW/update";
import { cardMessages } from "./zh-TW/card";
import { claimMessages } from "./zh-TW/claim";
import { drawerMessages } from "./zh-TW/drawer";
import { dashboardMessages } from "./zh-TW/dashboard";
import { trayMessages } from "./zh-TW/tray";
import { settingsMessages } from "./zh-TW/settings";
import { pluginsMessages } from "./zh-TW/plugins";
import { simMessages } from "./zh-TW/sim";
import { importMessages } from "./zh-TW/import";
import { logsMessages } from "./zh-TW/logs";
import { routingMessages } from "./zh-TW/routing";
import { apiMessages } from "./zh-TW/api";
import { agentsMessages } from "./zh-TW/agents";
import { toastMessages } from "./zh-TW/toast";
import { poolMessages } from "./zh-TW/pool";
import { toolsMessages } from "./zh-TW/tools";
import { errMessages } from "./zh-TW/err";
import { logMessages } from "./zh-TW/log";
import { backupMessages } from "./zh-TW/backup";
import { usageMessages } from "./zh-TW/usage";
import { onboardingMessages } from "./zh-TW/onboarding";
import { miscMessages } from "./zh-TW/misc";
import { compatMessages } from "./zh-TW/compat";
import { cockpitMessages } from "./zh-TW/cockpit";

// 显式标注 MessageDictionary：键缺失/多余仍由类型系统兜底。
export const zhTW: MessageDictionary = {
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
