// @vitest-environment jsdom
import React from "react";
import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
const invokeHolder = vi.hoisted(() => ({
  current: vi.fn() as ReturnType<typeof vi.fn>,
}));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => (invokeHolder.current as (...a: unknown[]) => unknown)(...args),
}));
import { PoolPrototypeProvider, usePoolPrototype } from "./usePoolPrototypeStore";
import { INITIAL_GATEWAY_STATE } from "../data/mockPoolData";
import type { AccountPool } from "../types/pool";
import type { ToastTone } from "../types/qwitch";

const PLAN_FIXTURE = {
  id: "pool-test",
  slug: "pool-test",
  name: "测试方案",
  description: "",
  sceneTag: "",
  enabled: true,
  strategy: "order",
  affinityMode: "auto_cache",
  skipActiveClientAccount: true,
  cooldownSeconds: 60,
  autoRefreshOn401: true,
  fallbackApiKeyEnabled: true,
  modelPolicies: [],
  members: [],
  todayRequests: 0,
  todayFailovers: 0,
  cacheHitRate: 0,
  createdAt: "2026-12-11T00:00:00Z",
} as unknown as AccountPool;

const WORKSPACE = {
  gateway: INITIAL_GATEWAY_STATE,
  pools: [PLAN_FIXTURE],
  candidates: [],
  agentBindings: [],
  traces: [],
};

describe("真机调度演练失败", () => {
  let invokeMock: ReturnType<typeof vi.fn>;
  let onToast: ReturnType<typeof vi.fn<(message: string, tone?: ToastTone) => void>>;

  beforeEach(() => {
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    onToast = vi.fn<(message: string, tone?: ToastTone) => void>();
    invokeMock = vi.fn(async (cmd: string) => {
      if (cmd === "run_pool_simulation_cmd") throw new Error("backend unavailable");
      return WORKSPACE;
    });
    invokeHolder.current = invokeMock;
  });

  afterEach(() => {
    cleanup();
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  it("后端失败时返回 null 且只提示失败，不把本地推演当结果", async () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: ({ children }: { children: React.ReactNode }) => (
        <PoolPrototypeProvider onToast={onToast}>{children}</PoolPrototypeProvider>
      ),
    });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    onToast.mockClear();

    let res: unknown = "unset";
    await act(async () => {
      res = await result.current.runPoolSimulation({
        agentId: "codex_desktop",
        poolId: PLAN_FIXTURE.id,
        modelId: "workbuddy/deepseek-v4-pro",
        prompt: "失败路径",
        failureMode: "none",
      });
    });

    expect(res).toBeNull();
    expect(onToast).toHaveBeenCalledWith(expect.stringContaining("调度演练失败"), "error");
    expect(onToast).not.toHaveBeenCalledWith(expect.anything(), "success");
  });
});
