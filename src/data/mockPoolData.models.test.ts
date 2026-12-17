// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import {
  buildLiveModelLabels,
  computeAgentExposedModels,
  computeExposedModelsByAgent,
  formatScopedModelId,
  getCatalogModelsForTool,
  groupExposedModelsByVendor,
  splitScopedModelId,
} from "./mockPoolData";
import { syncApiProviderBrandRegistry } from "../domain/toolRegistry";
import { getPluginCatalog, setPluginCatalog } from "../domain/pluginCatalog";
import type { AccountPool, AgentExposedModel, UpstreamAccountCandidate } from "../types/pool";

function makePool(): AccountPool {
  return {
    id: "pool-1",
    slug: "pool-1",
    name: "主力池",
    description: "",
    sceneTag: "",
    strategy: "order",
    affinityMode: "auto_cache",
    skipActiveClientAccount: false,
    cooldownSeconds: 60,
    autoRefreshOn401: true,
    fallbackApiKeyEnabled: false,
    enabled: true,
    todayRequests: 0,
    todayFailovers: 0,
    cacheHitRate: 0,
    createdAt: "2026-01-01T00:00:00Z",
    modelPolicies: [{ modelId: "trae_cn/kimi-k3", enabled: true }],
    members: [
      {
        id: "pm-1",
        accountId: "acc-1",
        toolId: "trae_cn",
        label: "Trae 账号",
        uidMasked: "1***2",
        supportedModels: ["trae_cn/kimi-k3"],
        tier: "t1_primary",
        channel: "rust_native",
        enabled: true,
        priority: 1,
        quotaPercent: 80,
        quotaText: "80%",
        accountStatus: "active",
      },
    ],
  } as unknown as AccountPool;
}

const candidate: UpstreamAccountCandidate = {
  accountId: "acc-1",
  toolId: "trae_cn",
  label: "Trae 账号",
  uidMasked: "1***2",
  channel: "rust_native",
  defaultModels: ["kimi-k3"],
  modelOptions: [
    {
      id: "kimi-k3",
      displayName: "Kimi K3（实时）",
      vendorWireId: "Kimi-K3",
      family: "Kimi",
      source: "live",
    },
  ],
  defaultTier: "t1_primary",
  quotaPercent: 80,
  quotaText: "80%",
  accountStatus: "active",
};

describe("模型目录：实时探测结果优先", () => {
  it("buildLiveModelLabels 按 工具/模型ID 聚合并优先实时来源", () => {
    const labels = buildLiveModelLabels([candidate]);
    expect(labels.get("trae_cn/kimi-k3")).toBe("Kimi K3（实时）");
  });

  it("getCatalogModelsForTool 合并实时候选，展示名与 wire id 取实时值", () => {
    const merged = getCatalogModelsForTool("trae_cn", [candidate]);
    const kimi = merged.find((m) => m.id === "kimi-k3");
    expect(kimi?.displayName).toBe("Kimi K3（实时）");
    expect(kimi?.vendorWireId).toBe("Kimi-K3");
    expect(kimi?.source).toBe("live");
  });

  it("computeAgentExposedModels 展示名优先使用实时探测名", () => {
    const pool = makePool();
    const labels = buildLiveModelLabels([candidate]);

    const withLive = computeAgentExposedModels(
      { agentId: "opencode", mountedPoolIds: ["pool-1"], defaultModelKey: null },
      [pool],
      Date.now(),
      labels
    );
    expect(withLive[0]?.displayName).toContain("Kimi K3（实时）");

    // 无实时数据时回落到静态目录展示名
    const withoutLive = computeAgentExposedModels(
      { agentId: "opencode", mountedPoolIds: ["pool-1"], defaultModelKey: null },
      [pool],
      Date.now()
    );
    expect(withoutLive[0]?.displayName).not.toContain("（实时）");
  });

  it("computeExposedModelsByAgent 汇总各 Agent 时也用实时探测名", () => {
    // 回归：左侧 Agent 列表之前直接调 computeAgentExposedModels 且**漏传**
    // liveModelLabels，列表里显示的是静态兜底目录里的旧名字，与右侧详情页
    // 显示的实时名字对不上。
    const pool = makePool();
    const labels = buildLiveModelLabels([candidate]);
    const bindings = [
      { agentId: "opencode", mountedPoolIds: ["pool-1"], defaultModelKey: null },
    ];
    const withLive = computeExposedModelsByAgent(bindings, [pool], Date.now(), labels);
    expect(withLive.get("opencode")?.[0]?.displayName).toContain(
      "Kimi K3（实时）"
    );

    // 无实时数据时回落到静态目录展示名
    const withoutLive = computeExposedModelsByAgent(
      bindings,
      [pool],
      Date.now(),
      new Map()
    );
    expect(withoutLive.get("opencode")?.[0]?.displayName).not.toContain(
      "（实时）"
    );
  });

  it("getCatalogModelsForTool 同工具多账号时保留更完整的多档位实时上下文", () => {
    const staleCand: UpstreamAccountCandidate = {
      ...candidate,
      accountId: "acc-old",
      modelOptions: [
        {
          id: "deepseek-v4.1-flash",
          displayName: "DeepSeek V4.1 Flash",
          vendorWireId: "DeepSeek-V4.1-Flash",
          contextWindow: 1_000_000,
          contextSource: "meta",
          family: "DeepSeek",
          source: "live",
        },
      ],
    };
    const tieredCand: UpstreamAccountCandidate = {
      ...candidate,
      accountId: "acc-live",
      modelOptions: [
        {
          id: "deepseek-v4.1-flash",
          displayName: "DeepSeek V4.1 Flash",
          vendorWireId: "DeepSeek-V4.1-Flash",
          contextWindow: 256_000,
          contextSource: "live",
          contextWindowTiers: [
            { key: "dev", label: "标准", tokens: 256_000 },
            { key: "max", label: "MAX", tokens: 1_000_000 },
          ],
          family: "DeepSeek",
          source: "live",
        },
      ],
    };
    const merged = getCatalogModelsForTool("trae_cn", [staleCand, tieredCand]);
    const ds = merged.find((m) => m.id === "deepseek-v4.1-flash");
    expect(ds?.contextWindow).toBe(256_000);
    expect(ds?.contextSource).toBe("live");
    expect(ds?.contextWindowTiers?.length).toBe(2);
  });

  it("splitScopedModelId 与 formatScopedModelId 正确识别 api_* 厂商前缀并保持幂等", () => {
    expect(splitScopedModelId("api_deepseek/deepseek-chat")).toEqual({
      toolId: "api_deepseek",
      modelId: "deepseek-chat",
    });
    expect(splitScopedModelId("api_openrouter/anthropic/claude-sonnet-4")).toEqual({
      toolId: "api_openrouter",
      modelId: "anthropic/claude-sonnet-4",
    });
    expect(splitScopedModelId("deepseek-ai/DeepSeek-V3")).toEqual({
      toolId: null,
      modelId: "deepseek-ai/DeepSeek-V3",
    });
    expect(formatScopedModelId("api_deepseek", "api_deepseek/deepseek-chat")).toBe(
      "api_deepseek/deepseek-chat"
    );
    expect(formatScopedModelId("api_openrouter", "anthropic/claude-sonnet-4")).toBe(
      "api_openrouter/anthropic/claude-sonnet-4"
    );
  });

  it("按厂商分组生效模型：单厂商不分组、默认模型组内置顶、未识别厂商排最后", () => {
    const exposedModel = (overrides: Partial<AgentExposedModel>): AgentExposedModel => ({
      key: "k",
      poolId: "pool-1",
      poolName: "主力池",
      modelId: "trae_cn/kimi-k3",
      displayName: "Trae · Kimi K3",
      wireModelId: "trae_cn/kimi-k3",
      isClaudeDisguised: false,
      accountCount: 1,
      healthyAccountCount: 1,
      tierSummary: "T1×1",
      isDefault: false,
      collision: false,
      ...overrides,
    });

    // 单厂商保持平铺，不引入分组层级
    expect(groupExposedModelsByVendor([exposedModel({})])).toEqual([]);

    const groups = groupExposedModelsByVendor([
      exposedModel({ key: "trae-normal", modelId: "trae_cn/kimi-k3" }),
      exposedModel({ key: "trae-default", modelId: "trae_cn/glm-5", isDefault: true }),
      exposedModel({ key: "wb", modelId: "workbuddy/deepseek-v4-pro" }),
      exposedModel({ key: "legacy", modelId: "legacy-bare-model" }),
    ]);

    expect(groups).toHaveLength(3);
    const traeGroup = groups.find((group) => group.toolId === "trae_cn");
    expect(traeGroup?.items.map((item) => item.key)).toEqual(["trae-default", "trae-normal"]);
    expect(groups.find((group) => group.toolId === "workbuddy")?.items).toHaveLength(1);
    // 裸模型 id 无法归属厂商，固定落在最后一组
    expect(groups[groups.length - 1].toolId).toBeNull();
  });
});

describe("对外模型 ID 与后端网关口径一致", () => {
  const makeApiPool = (): AccountPool =>
    ({
      id: "pool-api",
      slug: "api",
      name: "API 池",
      description: "",
      sceneTag: "",
      strategy: "order",
      affinityMode: "auto_cache",
      skipActiveClientAccount: false,
      cooldownSeconds: 60,
      autoRefreshOn401: true,
      fallbackApiKeyEnabled: false,
      enabled: true,
      todayRequests: 0,
      todayFailovers: 0,
      cacheHitRate: 0,
      createdAt: "2026-01-01T00:00:00Z",
      modelPolicies: [
        { modelId: "api_custom_a/deepseek-v3", enabled: true, fallbackModelId: null },
        { modelId: "api_custom_b/deepseek-v3", enabled: true, fallbackModelId: null },
      ],
      members: [
        {
          id: "pm-a",
          accountId: "acc-a",
          toolId: "api_custom_a",
          label: "A 号",
          uidMasked: "1***2",
          supportedModels: ["api_custom_a/deepseek-v3"],
          tier: "t1_primary",
          channel: "api_key",
          enabled: true,
          priority: 1,
          quotaPercent: 80,
          quotaText: "80%",
          accountStatus: "active",
        },
        {
          id: "pm-b",
          accountId: "acc-b",
          toolId: "api_custom_b",
          label: "B 号",
          uidMasked: "3***4",
          supportedModels: ["api_custom_b/deepseek-v3"],
          tier: "t1_primary",
          channel: "api_key",
          enabled: true,
          priority: 2,
          quotaPercent: 80,
          quotaText: "80%",
          accountStatus: "active",
        },
      ],
    }) as unknown as AccountPool;

  afterEach(() => {
    syncApiProviderBrandRegistry([]);
  });

  it("单个 API 厂商用显示名做前缀（与网关下发一致）", () => {
    syncApiProviderBrandRegistry([{ id: "api_custom_a", name: "书生" }]);
    const pool = makeApiPool();
    pool.modelPolicies = [
      { modelId: "api_custom_a/deepseek-v3", enabled: true, fallbackModelId: null },
    ];

    const exposed = computeAgentExposedModels(
      { agentId: "opencode", mountedPoolIds: ["pool-api"], defaultModelKey: null },
      [pool],
      Date.now()
    );

    expect(exposed[0]?.wireModelId).toBe("书生/deepseek-v3");
  });

  it("两个同名 API 厂商退回内部 tool id，保证对外 ID 唯一且可区分", () => {
    // 回归：显示名由用户可改且不唯一，同名厂商会算出同一个对外 ID，
    // 网关反查只命中第一个，另一个厂商的模型永远不可达且不报错。
    syncApiProviderBrandRegistry([
      { id: "api_custom_a", name: "同名厂商" },
      { id: "api_custom_b", name: "同名厂商" },
    ]);

    const exposed = computeAgentExposedModels(
      { agentId: "opencode", mountedPoolIds: ["pool-api"], defaultModelKey: null },
      [makeApiPool()],
      Date.now()
    );

    expect(exposed.map((m) => m.wireModelId).sort()).toEqual([
      "api_custom_a/deepseek-v3",
      "api_custom_b/deepseek-v3",
    ]);
    expect(new Set(exposed.map((m) => m.displayName)).size).toBe(2);
    expect(exposed.every((m) => m.collision)).toBe(true);
  });

  it("splitScopedModelId 与 formatScopedModelId 正确识别 codex_sub/github_copilot/claude_sub/trae 及外部 egress 插件", () => {
    for (const [toolId, bare] of [
      ["codex_sub", "gpt-5.4"],
      ["github_copilot", "gpt-4o"],
      ["claude_sub", "claude-sonnet-4-6"],
      ["trae", "claude-3-7-sonnet"],
    ] as const) {
      const scoped = `${toolId}/${bare}`;
      expect(splitScopedModelId(scoped)).toEqual({ toolId, modelId: bare });
      expect(formatScopedModelId(toolId, scoped)).toBe(scoped);
    }

    const prevCatalog = getPluginCatalog();
    try {
      setPluginCatalog([
        {
          id: "ext_custom_egress",
          name: "Custom Egress",
          kind: "egress",
          source: "external",
          enabled: true,
          order: 100,
          brand: { shortTagline: "Custom" },
        },
      ]);
      expect(splitScopedModelId("ext_custom_egress/my-model")).toEqual({
        toolId: "ext_custom_egress",
        modelId: "my-model",
      });
      expect(formatScopedModelId("ext_custom_egress", "ext_custom_egress/my-model")).toBe(
        "ext_custom_egress/my-model"
      );
    } finally {
      setPluginCatalog(prevCatalog);
    }
  });
});
