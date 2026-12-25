// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { t } from "../../i18n";
import type { AccountPool } from "../../types/pool";
import type { GatewayUsageOverview } from "../../types/usage";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

vi.mock("../../context/QwitchContext", () => ({
  useOptionalQwitch: () => ({ apiProviders: [] }),
  useToastActions: () => ({ showToast: vi.fn() }),
}));

vi.mock("../../context/usePoolPrototypeStore", () => ({
  usePoolBindings: () => ({ agentBindings: [] }),
  usePoolActions: () => ({ refreshWorkspace: vi.fn() }),
}));

vi.mock("../ui/gsap", () => ({
  useStaggerEntrance: vi.fn(),
}));

import { GatewayUsagePanel } from "./GatewayUsagePanel";

afterEach(cleanup);

function makePool(name: string): AccountPool {
  return {
    id: "pool-1",
    slug: "pool-1",
    name,
    description: "",
    sceneTag: "",
    enabled: true,
    strategy: "order",
    affinityMode: "auto_cache",
    skipActiveClientAccount: false,
    cooldownSeconds: 60,
    autoRefreshOn401: true,
    fallbackApiKeyEnabled: true,
    modelPolicies: [],
    members: [],
    todayRequests: 0,
    todayFailovers: 0,
    cacheHitRate: 0,
    createdAt: "2026-11-24T00:00:00Z",
  };
}

const EMPTY_OVERVIEW: GatewayUsageOverview = {
  days: 7,
  kpi: {
    totalRequests: 0,
    successCount: 0,
    failoverCount: 0,
    failedCount: 0,
    measuredCount: 0,
    measuredCoveragePct: 0,
    inputTokens: 0,
    outputTokens: 0,
    cacheReadTokens: 0,
    cacheWriteTokens: 0,
    reasoningTokens: 0,
    totalTokens: 0,
    estimatedTokens: 0,
    cacheHitRatePct: 0,
    avgTtftMs: 0,
    p95TtftMs: 0,
    avgOutputTps: 0,
    estimatedApiCosts: {},
  },
  trend: [],
  byAccount: [],
  byPool: [],
  byAgent: [],
  byModel: [],
  byTool: [],
  apiModelOptions: [],
};

describe("GatewayUsagePanel", () => {
  it("清理确认弹窗本地化号池名，不泄漏原始 ERR 码", async () => {
    vi.mocked(invoke).mockResolvedValue(EMPTY_OVERVIEW);
    render(
      <GatewayUsagePanel
        pools={[makePool("ERR_POOL_DEFAULT_PLAN_NAME")]}
        isTauriRuntime
      />
    );

    fireEvent.click(await screen.findByRole("combobox", { name: t("usage.ariaPool") }));
    fireEvent.click(screen.getByRole("option", { name: "默认方案" }));

    fireEvent.click(screen.getByRole("button", { name: t("usage.moreActions") }));
    fireEvent.click(screen.getByRole("menuitem", { name: t("usage.purgeBtn") }));

    expect(
      screen.getByText(t("usage.purgeScoped", { filters: "默认方案" }))
    ).toBeTruthy();
    expect(document.body.textContent).not.toContain("ERR_");
  });
});
