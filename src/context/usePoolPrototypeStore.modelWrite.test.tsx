// @vitest-environment jsdom
import React from "react";
import { cleanup, act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
const invokeHolder = vi.hoisted(() => ({
  current: vi.fn() as ReturnType<typeof vi.fn>,
}));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => (invokeHolder.current as (...a: unknown[]) => unknown)(...args),
}));
import { PoolPrototypeProvider, usePoolPrototype } from "./usePoolPrototypeStore";
import { applyToolModelPlanToPool } from "./usePoolPrototypeStore.modelPlan";
import { INITIAL_GATEWAY_STATE } from "../data/mockPoolData";
import type { AccountPool } from "../types/pool";

/** 模型勾选现在挂在方案上，因此工作区里必须有一个方案可写。 */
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

const EMPTY_WORKSPACE = {
  gateway: INITIAL_GATEWAY_STATE,
  pools: [PLAN_FIXTURE],
  candidates: [],
  agentBindings: [],
  traces: [],
};

function createWrapper(onToast = vi.fn()) {
  return function Wrapper({ children }: { children: React.ReactNode }) {
    return <PoolPrototypeProvider onToast={onToast}>{children}</PoolPrototypeProvider>;
  };
}

describe("Agent 页高频操作的往返开销", () => {
  let invokeMock: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    invokeMock = vi.fn(async (cmd: string) => {
      if (cmd === "get_pool_workspace_state") return EMPTY_WORKSPACE;
      if (cmd === "detect_agent_running_cmd") return [];
      if (cmd === "ensure_upstream_models_cmd") {
        return {
          probedCount: 0,
          skippedCount: 0,
          noCredentialCount: 0,
          liveCount: 0,
          fallbackCount: 0,
          failedCount: 0,
        };
      }
      if (cmd === "set_plan_tool_models_cmd") return EMPTY_WORKSPACE;
      if (cmd === "apply_account_preset_models_cmd") return EMPTY_WORKSPACE;
      throw new Error(`unexpected command: ${cmd}`);
    });
    invokeHolder.current = invokeMock;
  });

  afterEach(() => {
    cleanup();
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  it("连续勾选同一工具的多模型只下发一次写命令，且携带最终列表", async () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });
    // 现在模型勾选挂在方案上：直接取现成方案（本用例只关心命令合并，不关心绑定关系）
    const planId = PLAN_FIXTURE.id;
    // 等待挂载期的初始化命令跑完，避免干扰断言
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    invokeMock.mockClear();

    // 模拟用户连点：250ms 合并窗口内勾三次，最终列表为 3 个模型
    act(() => {
      result.current.setPlanToolModels(planId, "workbuddy", ["deepseek-v4-pro"]);
      result.current.setPlanToolModels(planId, "workbuddy", [
        "deepseek-v4-pro",
        "glm-5.3",
      ]);
      result.current.setPlanToolModels(planId, "workbuddy", [
        "deepseek-v4-pro",
        "glm-5.3",
        "kimi-k3.1-pro",
      ]);
    });

    // 合并窗口内不得已经发出写命令
    expect(
      invokeMock.mock.calls.filter(([cmd]) => cmd === "set_plan_tool_models_cmd")
    ).toHaveLength(0);

    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 350));
    });

    const writeCalls = invokeMock.mock.calls.filter(
      ([cmd]) => cmd === "set_plan_tool_models_cmd"
    );
    expect(writeCalls).toHaveLength(1);
    expect(writeCalls[0][1]).toMatchObject({
      poolId: planId,
      toolId: "workbuddy",
      modelIds: ["deepseek-v4-pro", "glm-5.3", "kimi-k3.1-pro"],
      enableListed: true,
    });
  });

  it("运行状态轮询走轻量命令，不再拉取全量工作区快照", async () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    invokeMock.mockClear();

    await act(async () => {
      result.current.refreshAgentRunning();
      await new Promise((resolve) => setTimeout(resolve, 20));
    });

    const commands = invokeMock.mock.calls.map(([cmd]) => cmd);
    expect(commands).toContain("detect_agent_running_cmd");
    expect(commands).not.toContain("get_pool_workspace_state");
  });

  it("批量套用推荐目录只发一次命令并给出一条汇总提示", async () => {
    const onToast = vi.fn();
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "get_pool_workspace_state") return EMPTY_WORKSPACE;
      if (cmd === "detect_agent_running_cmd") return [];
      if (cmd === "ensure_upstream_models_cmd") {
        return {
          probedCount: 0,
          skippedCount: 0,
          noCredentialCount: 0,
          liveCount: 0,
          fallbackCount: 0,
          failedCount: 0,
        };
      }
      if (cmd === "apply_tool_preset_models_cmd") {
        return {
          ...EMPTY_WORKSPACE,
          candidates: [
            {
              accountId: "acc-1",
              toolId: "codearts",
              modelOptions: [{ id: "m1" }, { id: "m2" }],
            },
            {
              accountId: "acc-2",
              toolId: "codearts",
              modelOptions: [{ id: "m1" }, { id: "m2" }],
            },
            {
              accountId: "acc-other",
              toolId: "trae_cn",
              modelOptions: [{ id: "x" }],
            },
          ],
        };
      }
      throw new Error(`unexpected command: ${cmd}`);
    });

    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(onToast),
    });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    invokeMock.mockClear();
    onToast.mockClear();

    await act(async () => {
      await result.current.applyToolPresetModels("codearts", ["acc-1", "acc-2"]);
    });

    const presetCalls = invokeMock.mock.calls.filter(
      ([cmd]) => cmd === "apply_tool_preset_models_cmd"
    );
    expect(presetCalls).toHaveLength(1);
    expect(presetCalls[0]?.[1]).toEqual({ toolId: "codearts", accountIds: ["acc-1", "acc-2"] });
    expect(onToast).toHaveBeenCalledTimes(1);
    expect(String(onToast.mock.calls[0]?.[0])).toContain("2");
  });

  it("一键套用推荐目录会调用后端命令，而不是只在前端改状态", async () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    invokeMock.mockClear();

    await act(async () => {
      result.current.applyAccountPresetModels("acc-codearts-1");
      await new Promise((resolve) => setTimeout(resolve, 30));
    });

    const call = invokeMock.mock.calls.find(
      ([cmd]) => cmd === "apply_account_preset_models_cmd"
    );
    expect(call?.[1]).toMatchObject({ accountId: "acc-codearts-1" });
  });

  it("模型写入失败时保留乐观勾选并自动重试，不会静默回退", async () => {
    const onToast = vi.fn();
    const planWithMember = {
      ...PLAN_FIXTURE,
      members: [
        {
          id: "pm-1",
          accountId: "acc-1",
          toolId: "workbuddy",
          label: "账号 1",
          uidMasked: "u***1",
          supportedModels: [],
          tier: "t1_primary",
          channel: "rust_native",
          enabled: true,
          priority: 1,
          quotaPercent: 50,
          quotaText: "",
        },
      ],
    } as unknown as AccountPool;
    const workspace = { ...EMPTY_WORKSPACE, pools: [planWithMember] };
    const workspaceAfterWrite = {
      ...EMPTY_WORKSPACE,
      pools: [
        applyToolModelPlanToPool(
          planWithMember,
          "workbuddy",
          ["workbuddy/deepseek-v4-pro"],
          true
        ),
      ],
    };
    let writeAttempts = 0;
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "get_pool_workspace_state") return workspace;
      if (cmd === "detect_agent_running_cmd") return [];
      if (cmd === "ensure_upstream_models_cmd") {
        return {
          probedCount: 0,
          skippedCount: 0,
          noCredentialCount: 0,
          liveCount: 0,
          fallbackCount: 0,
          failedCount: 0,
        };
      }
      if (cmd === "set_plan_tool_models_cmd") {
        writeAttempts += 1;
        if (writeAttempts === 1) throw new Error("disk full");
        return workspaceAfterWrite;
      }
      throw new Error(`unexpected command: ${cmd}`);
    });

    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(onToast),
    });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    invokeMock.mockClear();
    onToast.mockClear();

    act(() => {
      result.current.setPlanToolModels(PLAN_FIXTURE.id, "workbuddy", ["deepseek-v4-pro"]);
    });

    // 首次下发失败并触发 refreshWorkspace：乐观勾选不能被后端空快照抹掉
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 350));
    });
    expect(writeAttempts).toBe(1);
    expect(
      result.current.getPlanToolEnabledModelIds(PLAN_FIXTURE.id, "workbuddy")
    ).toEqual(["deepseek-v4-pro"]);
    expect(onToast).toHaveBeenCalledWith(expect.stringContaining("操作同步失败"), "error");

    // 自动重试成功后清除 pending 并提示成功
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 1100));
    });
    expect(writeAttempts).toBe(2);
    expect(
      result.current.getPlanToolEnabledModelIds(PLAN_FIXTURE.id, "workbuddy")
    ).toEqual(["deepseek-v4-pro"]);
    expect(onToast).toHaveBeenCalledWith(expect.stringContaining("已更新"), "success");
  });
});
