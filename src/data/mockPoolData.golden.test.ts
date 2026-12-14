// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import rawFixture from "./__fixtures__/exposedModels.golden.json";
import { computeAgentExposedModels } from "./mockPoolData";
import {
  getToolBrandMeta,
  isApiProviderTool,
  syncApiProviderBrandRegistry,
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

const VENDOR_PLACEHOLDER = "<vendor>";

/** 模型 id 里的厂商段（`workbuddy/xxx` → `workbuddy`）；裸模型返回 null。 */
function vendorToolId(modelId: string): string | null {
  const slash = modelId.indexOf("/");
  return slash > 0 ? modelId.slice(0, slash) : null;
}

/**
 * 展示名里的「厂商名」这一段允许两端不同，其余部分必须逐字节一致：
 *
 * - API 厂商：显示名由后端注入，并且会进入对外模型 ID，原样比对；
 * - 内置厂商：前端走 i18n 词典（可按语言不同），后端走厂商静态表，
 *   各自把厂商名替换成占位符后再比对，池名前缀、撞车后缀与模型名仍受契约保护。
 */
function projectDisplayName(model: AgentExposedModel, vendorName: string | undefined): string {
  const toolId = vendorToolId(model.modelId);
  if (!toolId || isApiProviderTool(toolId) || !vendorName) return model.displayName;
  return model.displayName.split(vendorName).join(VENDOR_PLACEHOLDER);
}

function project(model: AgentExposedModel, vendorName: string | undefined): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const field of CONTRACT_FIELDS) {
    out[field] =
      field === "displayName" ? projectDisplayName(model, vendorName) : model[field];
  }
  return out;
}

describe("对外暴露模型跨端契约（golden fixture）", () => {
  afterEach(() => {
    syncApiProviderBrandRegistry([]);
  });

  for (const testCase of fixture.cases) {
    it(`与 Rust 实现逐字段一致：${testCase.name}`, () => {
      // API 厂商显示名与 Rust 侧的注入解析保持同一份映射。
      syncApiProviderBrandRegistry(
        Object.entries(fixture.displayNames).map(([id, name]) => ({ id, name }))
      );

      const actual = computeAgentExposedModels(
        {
          agentId: testCase.agentId,
          mountedPoolIds: testCase.mountedPoolIds,
          defaultModelKey: testCase.defaultModelKey,
        },
        testCase.pools,
        fixture.nowMs
      );

      expect(
        actual.map((model) => {
          const toolId = vendorToolId(model.modelId);
          return project(model, toolId ? getToolBrandMeta(toolId).name : undefined);
        })
      ).toEqual(
        testCase.expected.map((model) => {
          const toolId = vendorToolId(model.modelId);
          return project(model, toolId ? fixture.toolDisplayNames[toolId] : undefined);
        })
      );
    });
  }

  it("内置厂商在插件目录未加载时也要有显示名，不得回退到原始 tool id", () => {
    // 后端厂商清单由 Rust 生成进 fixture，前端不重复维护这份列表。
    for (const toolId of Object.keys(fixture.toolDisplayNames)) {
      const name = getToolBrandMeta(toolId).name;
      expect(name, `${toolId} 的显示名不应回退到原始 id`).not.toBe(toolId);
      expect(name.trim(), `${toolId} 的显示名不应为空`).not.toBe("");
    }
  });
});
