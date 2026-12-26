import { describe, expect, it } from "vitest";
import rawFixture from "../data/__fixtures__/claimRules.golden.json";
import {
  DAILY_RESET_TOOLS,
  MANUAL_CLAIM_ONLY_TOOLS,
  MISSING_SNAPSHOT_EXEMPT_TOOLS,
  getEffectiveClaimStatus,
  isManualClaimOnlyTool,
} from "./selectors";
import type { AccountSummary, ToolId } from "../types/qwitch";

interface ClaimRulesGolden {
  note: string;
  providers: Array<{ id: string; aliases: string[] }>;
  dailyResetTools: string[];
}

const fixture = rawFixture as unknown as ClaimRulesGolden;
const allToolIds = fixture.providers.flatMap((p) => [p.id, ...p.aliases]);

function makeAcc(toolId: string, nowIso: string): AccountSummary {
  return {
    id: `acc-${toolId}`,
    toolId: toolId as ToolId,
    label: toolId,
    uidMasked: "u_12****ab",
    status: "active",
    isActiveOnClient: false,
    hasLocalSnapshot: true,
    hasApiToken: true,
    lastClaimedAt: nowIso,
    latestQuota: { claimStatus: "available", buckets: [], fetchedAt: nowIso },
    updatedAt: nowIso,
  };
}

describe("领取规则跨端契约（golden fixture）", () => {
  it("每日重置型工具清单与 Rust 实现逐项一致", () => {
    expect([...DAILY_RESET_TOOLS].sort()).toEqual([...fixture.dailyResetTools].sort());
  });

  it("getEffectiveClaimStatus 的每日重置覆盖行为与 Rust 口径一致", () => {
    const nowIso = new Date().toISOString();
    for (const toolId of allToolIds) {
      const expected = fixture.dailyResetTools.includes(toolId) ? "claimed" : "available";
      expect(getEffectiveClaimStatus(makeAcc(toolId, nowIso)), toolId).toBe(expected);
    }
  });

  it("前端硬编码的工具清单只引用 Rust 已注册的内置厂商 id 或别名", () => {
    const known = new Set(allToolIds);
    for (const id of [
      ...DAILY_RESET_TOOLS,
      ...MANUAL_CLAIM_ONLY_TOOLS,
      ...MISSING_SNAPSHOT_EXEMPT_TOOLS,
    ]) {
      expect(known.has(id), id).toBe(true);
    }
    for (const id of allToolIds) {
      expect(isManualClaimOnlyTool(id as ToolId), id).toBe(
        MANUAL_CLAIM_ONLY_TOOLS.includes(id as ToolId)
      );
    }
  });
});
