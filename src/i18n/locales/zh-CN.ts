export const zhCN = {
  // ---- 通用 ----
  "common.save": "保存",
  "common.saving": "保存中…",
  "common.cancel": "取消",
  "common.confirm": "确认",
  "common.close": "关闭",
  "common.delete": "删除",
  "common.edit": "编辑",
  "common.refresh": "刷新",
  "common.reset": "重置",
  "common.search": "搜索",
  "common.clearSearch": "清除搜索",
  "common.all": "全部",
  "common.enabled": "已启用",
  "common.disabled": "已停用",
  "common.unsaved": "未保存",
  "common.instantEffect": "即时生效",
  "common.copied": "已复制",

  // ---- 设置页：语言切换 ----
  "settings.general.languageTitle": "界面语言 / Language",
  "settings.general.languageDesc": "支持跟随系统、简体中文、繁體中文与 English，主窗口与托盘同步切换。",
  "settings.general.languageSystem": "跟随系统",
  "settings.general.languageZhCN": "简体中文",
  "settings.general.languageZhTW": "繁體中文",
  "settings.general.languageEn": "English",
} as const;

export type MessageKey = keyof typeof zhCN;
export type MessageDictionary = Record<MessageKey, string>;
