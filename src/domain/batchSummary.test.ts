// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { setGlobalLocale } from "../i18n";
import { batchSummaryOutcome, renderBatchSummary } from "./batchSummary";
import type { BatchSummary } from "../types/qwitch";

function summary(overrides: Partial<BatchSummary> = {}): BatchSummary {
  return { kind: "claim_done", ...overrides };
}

afterEach(() => setGlobalLocale("zh-CN", false));

describe("renderBatchSummary", () => {
  it("renders claim/refresh terminal summaries with tails in the active locale", () => {
    setGlobalLocale("en", false);
    expect(
      renderBatchSummary(summary({ succeeded: 3, skipped: 1, failed: 2, breakerTools: 1 }))
    ).toBe("Claim queue complete: 3 succeeded, 1 idempotent skips, 2 failed; 1 tool(s) halted by the risk-control breaker");

    setGlobalLocale("zh-CN", false);
    expect(
      renderBatchSummary(summary({ succeeded: 3, skipped: 1, failed: 2, deviceLimitSkipped: 4 }))
    ).toBe("串行领取完成：成功 3 个，幂等跳过 1 个，异常 2 个，设备日额度限制跳过 4 个账号");
  });

  it("renders stage lines and the cold-switch failure tail", () => {
    setGlobalLocale("zh-CN", false);
    expect(renderBatchSummary(summary({ kind: "switching", label: "主力号" }))).toBe(
      "正在切换桌面端：主力号…"
    );
    expect(
      renderBatchSummary(
        summary({ kind: "cold_switch_claim_done", succeeded: 2, switchFailed: 1 })
      )
    ).toBe("串行领取完成：成功 2 个，幂等跳过 0 个，异常 0 个（1 个账号冷切失败）");
  });

  it("returns null for an unregistered kind so the caller falls back to summaryText", () => {
    expect(renderBatchSummary(summary({ kind: "mystery_kind" }))).toBeNull();
  });
});

describe("batchSummaryOutcome", () => {
  it("classifies by structured counts without touching any display text", () => {
    expect(batchSummaryOutcome(summary({ succeeded: 3, failed: 1 }))).toBe("failure");
    expect(
      batchSummaryOutcome(summary({ kind: "cold_switch_claim_done", switchFailed: 2 }))
    ).toBe("failure");
    expect(batchSummaryOutcome(summary({ succeeded: 0, skipped: 4 }))).toBe("all-skipped");
    expect(batchSummaryOutcome(summary({ succeeded: 2 }))).toBe("success");
  });
});
