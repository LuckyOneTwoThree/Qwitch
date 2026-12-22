import { describe, expect, it } from "vitest";
import { createMockCockpitSnapshot } from "./mockCockpitSnapshot";

describe("createMockCockpitSnapshot", () => {
  it("provides a self-consistent sample snapshot for the capsule preview", () => {
    const nowMs = 1_792_600_000_000;
    const snapshot = createMockCockpitSnapshot(nowMs);

    expect(snapshot.generatedAtMs).toBe(nowMs);
    expect(snapshot.gatewayRunning).toBe(true);
    expect(snapshot.connectedAgents?.length).toBeGreaterThan(1);
    expect(snapshot.selectedPoolId).toBe("pool-coding");

    const bottleneck = snapshot.bottleneck;
    expect(bottleneck).toBeTruthy();
    expect(bottleneck?.remainingPercent).toBeLessThan(20);
    expect(bottleneck?.sameModelAlternatives.length).toBeGreaterThan(0);

    const scopedPoolIds = snapshot.miniAccounts
      .filter((acc) => acc.accountId !== bottleneck?.accountId)
      .flatMap((acc) => acc.poolIds ?? []);
    expect(scopedPoolIds).toContain(snapshot.selectedPoolId);
    expect(new Set(snapshot.miniAccounts.map((acc) => acc.toolId)).size).toBeGreaterThan(1);
  });
});
