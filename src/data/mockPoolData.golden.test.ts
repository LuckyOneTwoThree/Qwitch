// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import rawFixture from "./__fixtures__/exposedModels.golden.json";
import { computeAgentExposedModels } from "./mockPoolData";
import {
  getExposedVendorName,
  getToolBrandMeta,
  syncApiProviderBrandRegistry,
  syncExposedVendorNames,
} from "../domain/toolRegistry";
import type { AccountPool, AgentExposedModel, TargetAgentId } from "../types/pool";

interface GoldenCase {
  name: string;
  agentId: TargetAgentId;
  mountedPoolIds: string[];
  defaultModelKey: string | null;
  pools: AccountPool[];
  expected: AgentExposedModel[];
}

interface GoldenFixture {
  nowMs: number;
  /** API 厂商 id → 后端注入的显示名。 */
  displayNames: Record<string, string>;
  /** 内置厂商 id（含历史别名）→ 后端静态显示名。 */
  toolDisplayNames: Record<string, string>;
  cases: GoldenCase[];
}

const fixture = rawFixture as unknown as GoldenFixture;

/**
 * 跨端契约字段：前端类型与 Rust `AgentExposedModel` 的交集。
 * Rust 侧独有的 `contextWindow` / `maxOutputTokens` / `supportsReasoning` 不参与比对。
 */
const CONTRACT_FIELDS = [
  "key",
  "poolId",
  "poolName",
  "modelId",
  "displayName",
  "wireModelId",
  "isClaudeDisguised",
  "accountCount",
  "healthyAccountCount",
  "tierSummary",
  "isDefault",
  "collision",
] as const;

function project(model: AgentExposedModel): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const field of CONTRACT_FIELDS) {
    out[field] = model[field];
  }
  return out;
}

describe("对外暴露模型跨端契约（golden fixture）", () => {
  afterEach(() => {
    syncApiProviderBrandRegistry([]);
    syncExposedVendorNames(null);
  });

  for (const testCase of fixture.cases) {
    it(`与 Rust 实现逐字段一致：${testCase.name}`, () => {
      // 两端走同一条厂商名解析：API 厂商来自品牌注册表，内置厂商来自工作区下发的映射。
      // 厂商名会进 `displayName` 与对外模型 ID 前缀，因此必须逐字节一致，不做占位符归一化。
      syncApiProviderBrandRegistry(
        Object.entries(fixture.displayNames).map(([id, name]) => ({ id, name }))
      );
      syncExposedVendorNames(fixture.toolDisplayNames);

      const actual = computeAgentExposedModels(
        {
          agentId: testCase.agentId,
          mountedPoolIds: testCase.mountedPoolIds,
          defaultModelKey: testCase.defaultModelKey,
        },
        testCase.pools,
        fixture.nowMs
      );

      expect(actual.map(project)).toEqual(testCase.expected.map(project));
    });
  }

  it("内置厂商在插件目录未加载时也要有显示名，不得回退到原始 tool id", () => {
    // 后端厂商清单由 Rust 生成进 fixture，前端不重复维护这份列表。
    // 这条守住回退路径：浏览器预览 / 旧快照没有后端映射时，仍由 i18n 词典兜底。
    for (const toolId of Object.keys(fixture.toolDisplayNames)) {
      const name = getToolBrandMeta(toolId).name;
      expect(name, `${toolId} 的显示名不应回退到原始 id`).not.toBe(toolId);
      expect(name.trim(), `${toolId} 的显示名不应为空`).not.toBe("");
    }
  });

  it("暴露模型厂商名以后端下发的映射为准，优先于 i18n 词典", () => {
    syncExposedVendorNames(fixture.toolDisplayNames);
    for (const [toolId, name] of Object.entries(fixture.toolDisplayNames)) {
      expect(getExposedVendorName(toolId), `${toolId} 应使用后端显示名`).toBe(name);
    }
  });
});
