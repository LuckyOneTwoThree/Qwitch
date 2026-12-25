// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RoutingTraceItem } from "../../types/pool";

const trace: RoutingTraceItem = {
  id: "tr-1",
  timestamp: "10:00:00",
  agentId: "dsh",
  poolId: "pool-1",
  poolName: "默认方案",
  incomingProtocol: "openai_chat",
  upstreamProtocol: "openai_chat",
  requestedModel: "deepseek-v4-pro",
  finalAccountLabel: "ERR_WIRING_PRE_OP_READ_FAILED|permission denied",
  finalToolId: "workbuddy",
  finalModel: "deepseek-v4-pro",
  status: "success",
  cacheAffinityHit: false,
  ttftMs: 120,
  totalTokens: 100,
  attempts: [],
};

vi.mock("../../components/ui/gsap", () => ({
  useGSAP: vi.fn(),
  gsap: { fromTo: vi.fn() },
  prefersReducedMotion: () => true,
}));

vi.mock("../../components/usage/GatewayUsagePanel", () => ({
  GatewayUsagePanel: () => null,
}));

vi.mock("../../context/QwitchContext", () => ({
  useOptionalQwitch: () => ({ adapters: [], apiProviders: [], isTauriRuntime: false }),
}));

vi.mock("../../context/usePoolPrototypeStore", () => ({
  usePoolTraces: () => ({ traces: [trace] }),
  usePoolPools: () => ({ pools: [] }),
  usePoolCandidates: () => ({ candidates: [] }),
  usePoolBindings: () => ({ agentBindings: [] }),
  usePoolWorkspaceStatus: () => ({ isWorkspaceReady: true }),
  usePoolActions: () => ({ refreshWorkspace: vi.fn() }),
}));

import { RoutingTraceView } from "./RoutingTraceView";

afterEach(cleanup);

describe("RoutingTraceView", () => {
  it("搜索命中本地化后的账号标签文本", () => {
    render(<RoutingTraceView onOpenSimulation={vi.fn()} />);

    fireEvent.click(screen.getByRole("radio", { name: "请求流水" }));
    expect(screen.getAllByText(/读取操作前配置失败/).length).toBeGreaterThan(0);

    fireEvent.change(screen.getByLabelText("搜索路由决策记录"), {
      target: { value: "读取操作前配置失败" },
    });

    expect(screen.getAllByText(/读取操作前配置失败/).length).toBeGreaterThan(0);
    expect(document.body.textContent).not.toContain("ERR_WIRING_PRE_OP_READ_FAILED");
  });
});
