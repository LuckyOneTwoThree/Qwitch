import { afterEach, describe, expect, it } from "vitest";
import { setPluginCatalog } from "../../domain/pluginCatalog";
import type { PluginItemDto } from "../../types/plugin";
import { buildToolRailIds } from "./agentToolRail";

function makePlugin(id: string, overrides: Partial<PluginItemDto> = {}): PluginItemDto {
  return {
    id,
    name: id,
    version: "1.0.0",
    order: 0,
    kind: "egress",
    transport: "builtin",
    source: "builtin",
    enabled: true,
    added: true,
    overridesBuiltin: false,
    shortTagline: "",
    brand: { shortTagline: "" },
    reasoningEfforts: [],
    wireProtocols: [],
    permissions: [],
    ...overrides,
  };
}

afterEach(() => setPluginCatalog([]));

/** 生产环境由插件目录下发；测试显式传入，避免依赖后端。 */
const TOOL_ORDER = [
  "trae_cn",
  "workbuddy",
  "workbuddy_ai",
  "qoder_cn",
  "minimax_code_cn",
  "lobsterai",
  "doubaowork",
  "codearts",
];

describe("buildToolRailIds", () => {
  it("只列出有账号的订阅工具，不铺内置全集", () => {
    // 旧实现从 7 个内置工具出发，于是没导入的 qoder/lobsterai/… 也占一排切换项
    expect(
      buildToolRailIds({
        candidateToolIds: ["trae_cn", "trae_cn", "workbuddy"],
        toolOrder: TOOL_ORDER,
      })
    ).toEqual(["trae_cn", "workbuddy"]);
  });

  it("已配过模型但账号已被删的工具仍保留，便于清理残留配置", () => {
    expect(
      buildToolRailIds({
        candidateToolIds: ["workbuddy"],
        configuredToolIds: ["codearts"],
      })
    ).toEqual(["workbuddy", "codearts"]);
  });

  it("插件停用后，仅凭账号不再展示，但已配置模型的工具仍保留用于清理", () => {
    setPluginCatalog([
      makePlugin("codearts", { enabled: false }),
      makePlugin("lobsterai", { enabled: false }),
    ]);
    expect(
      buildToolRailIds({
        candidateToolIds: ["lobsterai", "workbuddy"],
        configuredToolIds: ["codearts"],
        toolOrder: TOOL_ORDER,
      })
    ).toEqual(["workbuddy", "codearts"]);
  });

  it("插件移除后，仅凭账号不再展示，但已配置模型的工具仍保留用于清理", () => {
    setPluginCatalog([makePlugin("codearts", { added: false })]);
    expect(
      buildToolRailIds({
        candidateToolIds: ["codearts", "workbuddy"],
        configuredToolIds: ["codearts"],
        toolOrder: TOOL_ORDER,
      })
    ).toEqual(["workbuddy", "codearts"]);
  });

  it("没有任何账号时返回空数组（由视图给空态，而不是列一堆选不到的模型）", () => {
    expect(buildToolRailIds({ candidateToolIds: [] })).toEqual([]);
    expect(buildToolRailIds({ candidateToolIds: [], enabledApiProviderIds: [] })).toEqual([]);
  });

  it("启用的 API 厂商排在有账号的订阅之后，彼此按字母序", () => {
    expect(
      buildToolRailIds({
        candidateToolIds: ["qoder_cn"],
        enabledApiProviderIds: ["zhipu", "moonshot"],
      })
    ).toEqual(["qoder_cn", "moonshot", "zhipu"]);
  });

  it("有账号的工具按内置顺序排列，与账号数量无关", () => {
    expect(
      buildToolRailIds({
        candidateToolIds: ["codearts", "codearts", "codearts", "workbuddy"],
        toolOrder: TOOL_ORDER,
      })
    ).toEqual(["workbuddy", "codearts"]);
  });

  it("纯合规不可路由订阅（wireProtocols 为空）不出现在模型切换栏，除非已有残留配置", () => {
    setPluginCatalog([
      makePlugin("claude_sub", { kind: "egress", wireProtocols: [] }),
      makePlugin("codex_sub", { kind: "egress", wireProtocols: ["openai_responses"] }),
    ]);
    expect(
      buildToolRailIds({
        candidateToolIds: ["claude_sub", "codex_sub"],
        toolOrder: ["codex_sub", "claude_sub"],
      })
    ).toEqual(["codex_sub"]);
    expect(
      buildToolRailIds({
        candidateToolIds: ["claude_sub", "codex_sub"],
        configuredToolIds: ["claude_sub"],
        toolOrder: ["codex_sub", "claude_sub"],
      })
    ).toEqual(["codex_sub", "claude_sub"]);
  });
});
