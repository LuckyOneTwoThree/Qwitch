import type { AccountPool, AgentBinding, GatewayRuntimeState } from "../types/pool";
import { buildAgentConfigSnippets, makeDefaultModelKey } from "../domain/poolDomain";

export function createInitialAgentBindings(
  pools: AccountPool[],
  gateway: GatewayRuntimeState
): AgentBinding[] {
  if (!import.meta.env.DEV) return [];
  const raw: Omit<AgentBinding, "beforeSnippet" | "afterSnippet">[] = [
    {
      agentId: "dsh",
      name: "DeepSeek Harness",
      subtitle: "dsh 桌面端与 Web 代理 · 写入 llm-pi-ai 自定义路由",
      protocol: "openai_chat",
      configPath: "~/.dsh/profiles/desktop/cordis.patch.yml",
      installed: true,
      running: true,
      version: "0.2.1",
      status: "drifted",
      mountedPoolIds: ["pool-deep-reason"],
      defaultModelKey: makeDefaultModelKey("pool-deep-reason", "doubao-seed-2.1-pro"),
      driftReason:
        "检测到 ~/.dsh/.credentials.yaml 缺失 QWITCH_GATEWAY_KEY（仅写入了 .env，dsh 桌面版不读取 .env 会报鉴权缺失）",
      lastHitAt: "1 小时前",
      options: {
        dshDualCredsWritten: false,
      },
    },
    {
      agentId: "opencode",
      name: "OpenCode",
      subtitle: "CLI / TUI / OpenChamber 编码代理 · 支持多号池同列切换",
      protocol: "openai_chat",
      configPath: "~/.config/opencode/opencode.jsonc",
      installed: true,
      running: true,
      version: "2.2.6",
      status: "bound",
      mountedPoolIds: ["pool-coding-main", "pool-fast-daily"],
      defaultModelKey: makeDefaultModelKey("pool-coding-main", "deepseek-v4-pro"),
      lastHitAt: "12 分钟前",
      options: {
        opencodeSchemaVersion: "v2",
      },
    },
    {
      agentId: "codex_desktop",
      name: "Codex 桌面版",
      subtitle: "ChatGPT / Codex App · 独立 [model_providers.qwitch] Responses 端点",
      protocol: "openai_responses",
      configPath: "~/.codex/config.toml",
      installed: true,
      running: true,
      requiresRestartOnGatewayChange: true,
      version: "26.1021",
      status: "unbound",
      mountedPoolIds: [],
      defaultModelKey: null,
      proxyWarning: gateway.globalProxyDetected
        ? "检测到系统开启 HTTP 全局代理，Codex 内置 reqwest 默认不读 macOS 忽略列表，直连 127.0.0.1 可能返回 502（建议设置 NO_PROXY=127.0.0.1,localhost）"
        : undefined,
      options: {
        codexPreserveTable: true,
      },
    },
    {
      agentId: "claude_desktop",
      name: "Claude 桌面版",
      subtitle: "官方 3p 网关模式 · 同时挂载多号池，下拉框直选具体模型",
      protocol: "anthropic_messages",
      configPath: "~/Library/Application Support/Claude-3p/configLibrary/",
      installed: true,
      running: true,
      requiresRestartOnGatewayChange: true,
      version: "2.7032.0",
      status: "bound",
      mountedPoolIds: ["pool-coding-main", "pool-deep-reason"],
      defaultModelKey: makeDefaultModelKey("pool-coding-main", "deepseek-v4-pro"),
      lastHitAt: "3 分钟前",
      options: {
        claudeIsolatedTwin: false,
      },
    },
    {
      agentId: "mimo",
      name: "MiMo Code",
      subtitle: "小米 MiMo / MiMo Code · OpenCode 兼容 provider，直连本地网关",
      protocol: "openai_chat",
      configPath: "~/.config/mimocode/mimocode.jsonc",
      installed: true,
      running: true,
      requiresRestartOnGatewayChange: true,
      version: "MiMo Code",
      status: "unbound",
      mountedPoolIds: [],
      defaultModelKey: null,
      options: { opencodeSchemaVersion: "v1" },
    },
    {
      agentId: "zcode",
      name: "ZCode",
      subtitle: "ZCode 桌面版 · Anthropic Messages 自定义 provider",
      protocol: "anthropic_messages",
      configPath: "~/.zcode/v2/config.json",
      installed: true,
      running: true,
      requiresRestartOnGatewayChange: true,
      version: "ZCode",
      status: "unbound",
      mountedPoolIds: [],
      defaultModelKey: null,
      options: {},
    },
    {
      agentId: "hermes",
      name: "Hermes Agent",
      subtitle: "Nous Hermes Agent · ~/.hermes/config.yaml providers.qwitch",
      protocol: "openai_chat",
      configPath: "~/.hermes/config.yaml",
      installed: true,
      running: false,
      requiresRestartOnGatewayChange: true,
      version: "1.0.4",
      status: "unbound",
      mountedPoolIds: [],
      defaultModelKey: null,
      options: {},
    },
  ];

  return raw.map((item) => {
    const snippets = buildAgentConfigSnippets(
      item.agentId,
      item.mountedPoolIds,
      item.defaultModelKey,
      pools,
      gateway,
      item.options,
      item.status === "drifted"
    );
    return {
      ...item,
      ...snippets,
    };
  });
}
