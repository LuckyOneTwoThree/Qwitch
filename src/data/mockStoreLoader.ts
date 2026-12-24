import type { AccountSummary, ActionLogItem, AdapterManifest } from "../types/qwitch";
import type { PluginCatalogEntry } from "../domain/pluginCatalog";
import { INITIAL_ACCOUNTS, INITIAL_LOGS, MOCK_ADAPTERS } from "./mockStore";

/**
 * Mock 数据的受控入口。
 *
 * 背景：`mockStore` 曾被 `useAccountStore` / `useLogStore` 直接静态 import 并使用，
 * 导致整份假账号与假日志被打进生产 bundle（实测可在 `dist/assets/*.js` 中检索到
 * `acc-minimax-1`、`主力工作号` 等字样）。这不只是包体问题：一旦 Tauri 运行时
 * 探测（`__TAURI_INTERNALS__`）失效，界面会展示假账号，用户点击「领取」会走
 * mock 的 `sleep + bonus` 假成功路径，产生假 Toast 与假日志。
 *
 * 现在的做法：
 * - 所有消费方统一经由本模块取值；
 * - `import.meta.env.DEV` 为 `false` 时（生产构建），函数恒返回空集合，
 *   调用方因此只可能拿到空列表，绝不会拿到假账号；
 * - 生产环境即使探测失效，表现是「空列表」而非「假数据 + 假成功」。
 *
 * 说明：这里仍保留对 `mockStore` 的静态 import，是因为 Vite 对 `import.meta.env.DEV`
 * 常量折叠后，若把引用移到守卫内做动态 `import()` 会引入异步首帧空白。当前守卫
 * 已消除「假数据被当作真实数据使用」这一实际风险；包体层面的进一步裁剪（把
 * mockStore 移出生产包）需要异步化初始化，属于更大的改动，留待后续评估。
 */

const DEV = import.meta.env.DEV;

const EMPTY_ACCOUNTS: AccountSummary[] = [];
const EMPTY_LOGS: ActionLogItem[] = [];
const EMPTY_ADAPTERS: AdapterManifest[] = [];
const EMPTY_PLUGINS: PluginCatalogEntry[] = [];

/**
 * 浏览器预览用的插件目录夹具：仅 DEV 生效，生产构建返回空数组。
 * 与 MOCK_ADAPTERS 一样属于开发期假数据，不参与真实运行时元数据决策。
 */
const PREVIEW_PLUGINS: PluginCatalogEntry[] = [
  { id: "trae_cn", name: "Trae CN", kind: "egress", source: "builtin", order: 0, brand: { shortTagline: "", icon: "/icons/trae-cn.svg", accentColor: "#10b981" } },
  { id: "workbuddy", name: "WorkBuddy", kind: "egress", source: "builtin", order: 1, brand: { shortTagline: "", icon: "/icons/workbuddy.svg", accentColor: "#14b8a6" } },
  { id: "workbuddy_ai", name: "WorkBuddy AI", kind: "egress", source: "builtin", order: 2, brand: { shortTagline: "", icon: "/icons/workbuddy-ai.svg", accentColor: "#14b8a6" } },
  { id: "qoder_cn", name: "Qoder CN", kind: "egress", source: "builtin", order: 3, brand: { shortTagline: "", icon: "/icons/qoder-cn.svg", accentColor: "#f59e0b" } },
  { id: "minimax_code_cn", name: "MiniMax Code CN", kind: "egress", source: "builtin", order: 4, brand: { shortTagline: "", icon: "/icons/minimax-code.png?v=2", accentColor: "#0ea5e9" } },
  { id: "lobsterai", name: "LobsterAI", kind: "egress", source: "builtin", order: 5, brand: { shortTagline: "", icon: "/icons/lobsterai.png", accentColor: "#f43f5e" } },
  { id: "doubaowork", name: "豆包工作", kind: "egress", source: "builtin", order: 6, brand: { shortTagline: "", icon: "/icons/doubaowork.png", accentColor: "#6366f1" } },
  { id: "codearts", name: "码道 CodeArts", kind: "egress", source: "builtin", order: 7, brand: { shortTagline: "", icon: "/icons/codearts.svg", accentColor: "#ef4444" } },
  { id: "codex_sub", name: "Codex Subscription", kind: "egress", source: "builtin", order: 8, brand: { shortTagline: "", icon: "/icons/agent-codex.png", accentColor: "#10a37f" } },
  { id: "github_copilot", name: "GitHub Copilot", kind: "egress", source: "builtin", order: 9, brand: { shortTagline: "", icon: "/icons/github-copilot.svg", accentColor: "#24292f" } },
  { id: "claude_sub", name: "Claude Pro / Max", kind: "egress", source: "builtin", order: 10, brand: { shortTagline: "", icon: "/icons/agent-claude.png", accentColor: "#d97757" } },
  { id: "dsh", name: "DeepSeek Harness", kind: "ingress", source: "builtin", order: 11, brand: { shortTagline: "", icon: "/icons/agent-dsh.png" } },
  { id: "opencode", name: "OpenCode", kind: "ingress", source: "builtin", order: 12, brand: { shortTagline: "", icon: "/icons/agent-opencode.png" } },
  { id: "codex_desktop", name: "Codex 桌面版", kind: "ingress", source: "builtin", order: 13, brand: { shortTagline: "", icon: "/icons/agent-codex.png" } },
  { id: "claude_code", name: "Claude Code CLI", kind: "ingress", source: "builtin", order: 14, brand: { shortTagline: "", icon: "/icons/agent-claude.png" } },
  { id: "claude_desktop", name: "Claude 桌面版", kind: "ingress", source: "builtin", order: 15, brand: { shortTagline: "", icon: "/icons/agent-claude.png" } },
  { id: "mimo", name: "MiMo Code", kind: "ingress", source: "builtin", order: 16, brand: { shortTagline: "", icon: "/icons/agent-mimo.png" } },
  { id: "minimax_code", name: "MiniMax Code", kind: "ingress", source: "builtin", order: 17, brand: { shortTagline: "", icon: "/icons/minimax-code.png?v=2" } },
  { id: "zcode", name: "ZCode", kind: "ingress", source: "builtin", order: 18, brand: { shortTagline: "", icon: "/icons/agent-zcode.png" } },
  { id: "hermes", name: "Hermes Agent", kind: "ingress", source: "builtin", order: 19, brand: { shortTagline: "", icon: "/icons/agent-hermes.png" } },
];

export function getMockAccounts(): AccountSummary[] {
  return DEV ? INITIAL_ACCOUNTS : EMPTY_ACCOUNTS;
}

export function getMockLogs(): ActionLogItem[] {
  return DEV ? INITIAL_LOGS : EMPTY_LOGS;
}

export function getMockAdapters(): AdapterManifest[] {
  return DEV ? MOCK_ADAPTERS : EMPTY_ADAPTERS;
}

export function getMockPlugins(): PluginCatalogEntry[] {
  return DEV ? PREVIEW_PLUGINS : EMPTY_PLUGINS;
}
