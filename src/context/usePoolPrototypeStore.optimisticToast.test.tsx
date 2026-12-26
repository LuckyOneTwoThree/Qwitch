// @vitest-environment jsdom
import React from "react";
import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from "vitest";

const invokeHolder = vi.hoisted(() => ({
  current: vi.fn() as ReturnType<typeof vi.fn>,
}));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => (invokeHolder.current as (...a: unknown[]) => unknown)(...args),
}));

import { PoolPrototypeProvider, usePoolPrototype } from "./usePoolPrototypeStore";
import { INITIAL_GATEWAY_STATE } from "../data/mockPoolData";
import type { AccountPool, AgentBinding } from "../types/pool";

function makePool(id: string, name: string): AccountPool {
  return {
    id,
    slug: id,
    name,
    description: "",
    sceneTag: "",
    enabled: true,
    strategy: "order",
    affinityMode: "auto_cache",
    skipActiveClientAccount: true,
    cooldownSeconds: 60,
    autoRefreshOn401: true,
    fallbackApiKeyEnabled: true,
    modelPolicies: [
      {
        modelId: "workbuddy/deepseek-v4-pro",
        enabled: true,
        fallbackModelId: null,
      },
    ],
    members: [
      {
        id: `pm-${id}-acc-1`,
        accountId: "acc-1",
        toolId: "workbuddy",
        label: "账号 1",
        uidMasked: "u***1",
        supportedModels: ["workbuddy/deepseek-v4-pro"],
        tier: "t1_primary",
        channel: "rust_native",
        enabled: true,
        priority: 1,
        quotaPercent: 50,
        quotaText: "",
      },
    ],
    todayRequests: 0,
    todayFailovers: 0,
    cacheHitRate: 0,
    createdAt: "2026-12-11T00:00:00Z",
  };
}

function makeBinding(agentId: "codex_desktop" | "opencode"): AgentBinding {
  return {
    agentId,
    name: agentId,
    subtitle: "",
    protocol: "openai_chat",
    configPath: "",
    installed: true,
    running: false,
    version: "",
    status: "bound",
    mountedPoolIds: ["pool-custom"],
    defaultModelKey: null,
    options: {},
    beforeSnippet: "",
    afterSnippet: "",
  };
}

const WORKSPACE = {
  gateway: INITIAL_GATEWAY_STATE,
  pools: [makePool("pool-default", "默认方案"), makePool("pool-custom", "自定义方案")],
  candidates: [],
  agentBindings: [makeBinding("codex_desktop"), makeBinding("opencode")],
  traces: [],
};

type ToastFn = (msg: string, tone?: string) => void;
type ToastMock = Mock<ToastFn>;

function createWrapper(onToast: ToastMock) {
  return function Wrapper({ children }: { children: React.ReactNode }) {
    return <PoolPrototypeProvider onToast={onToast}>{children}</PoolPrototypeProvider>;
  };
}

type ActionCase = {
  name: string;
  command: string;
  run: (actions: ReturnType<typeof usePoolPrototype>) => void | Promise<void>;
  expectedTone: "success" | "info" | "warning";
  expectedText: string;
};

const CASES: ActionCase[] = [
  {
    name: "updateAgentMountedPools",
    command: "update_agent_mounted_pools_cmd",
    run: (a) => a.updateAgentMountedPools("codex_desktop", ["pool-custom"]),
    expectedTone: "success",
    expectedText: "挂载配置",
  },
  {
    name: "setAgentDefaultModel",
    command: "set_agent_default_model_cmd",
    run: (a) => a.setAgentDefaultModel("codex_desktop", "pool-custom::workbuddy/deepseek-v4-pro"),
    expectedTone: "success",
    expectedText: "默认模型",
  },
  {
    name: "unbindAgent",
    command: "unbind_agent_cmd",
    run: (a) => a.unbindAgent("codex_desktop"),
    expectedTone: "info",
    expectedText: "还原",
  },
  {
    name: "bindAgentToPlan",
    command: "bind_agent_to_plan_cmd",
    run: (a) => a.bindAgentToPlan("opencode", "pool-custom"),
    expectedTone: "success",
    expectedText: "绑定到方案",
  },
  {
    name: "toggleAgentOption",
    command: "toggle_agent_option_cmd",
    run: (a) => a.toggleAgentOption("codex_desktop", "codexPreserveTable"),
    expectedTone: "info",
    expectedText: "专属挂载选项",
  },
  {
    name: "deletePool",
    command: "delete_account_pool",
    run: (a) => a.deletePool("pool-custom"),
    expectedTone: "warning",
    expectedText: "已删除号池",
  },
  {
    name: "clearPlanConfig",
    command: "clear_plan_config_cmd",
    run: (a) => a.clearPlanConfig("pool-custom", "models"),
    expectedTone: "success",
    expectedText: "已清空",
  },
  {
    name: "renameRoutingPlan",
    command: "update_account_pool",
    run: (a) => a.renameRoutingPlan("pool-custom", "新名字"),
    expectedTone: "success",
    expectedText: "方案已重命名",
  },
  {
    name: "promotePlanToolPrimaryAccount",
    command: "update_plan_tool_schedule_cmd",
    run: (a) => a.promotePlanToolPrimaryAccount("pool-custom", "workbuddy", "acc-1"),
    expectedTone: "success",
    expectedText: "当前主账号",
  },
  {
    name: "setAllPlanToolAccountsEnabled",
    command: "update_plan_tool_schedule_cmd",
    run: (a) => a.setAllPlanToolAccountsEnabled("pool-custom", "workbuddy", "all"),
    expectedTone: "success",
    expectedText: "全部可用账号",
  },
  {
    name: "sortPlanToolAccountsByQuota",
    command: "update_plan_tool_schedule_cmd",
    run: (a) => a.sortPlanToolAccountsByQuota("pool-custom", "workbuddy"),
    expectedTone: "success",
    expectedText: "按当前剩余额度",
  },
  {
    name: "toggleProxySimulation",
    command: "toggle_proxy_simulation_cmd",
    run: (a) => a.toggleProxySimulation(),
    expectedTone: "success",
    expectedText: "已关闭系统全局代理预警检测",
  },
];

async function setupPendingCommand(command: string, onToast: ToastMock) {
  let resolveCmd!: (ws: unknown) => void;
  let rejectCmd!: (err: Error) => void;
  const invokeMock = vi.fn((cmd: string) => {
    if (cmd === "get_pool_workspace_state") return Promise.resolve(WORKSPACE);
    if (cmd === "detect_agent_running_cmd") return Promise.resolve([]);
    if (cmd === "ensure_upstream_models_cmd") {
      return Promise.resolve({
        probedCount: 0,
        skippedCount: 0,
        noCredentialCount: 0,
        liveCount: 0,
        fallbackCount: 0,
        failedCount: 0,
      });
    }
    if (cmd === command) {
      return new Promise((resolve, reject) => {
        resolveCmd = resolve;
        rejectCmd = reject;
      });
    }
    throw new Error(`unexpected command: ${cmd}`);
  });
  invokeHolder.current = invokeMock;

  const { result } = renderHook(() => usePoolPrototype(), {
    wrapper: createWrapper(onToast),
  });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
  invokeMock.mockClear();
  onToast.mockClear();
  return { result, invokeMock, resolveCmd: () => resolveCmd, rejectCmd: () => rejectCmd };
}

describe("乐观更新先等命令成功再提示", () => {
  beforeEach(() => {
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
  });

  afterEach(() => {
    cleanup();
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  it.each(CASES)("$name 成功后才弹出成功提示", async (c) => {
    const onToast = vi.fn<ToastFn>();
    const { result, invokeMock, resolveCmd } = await setupPendingCommand(c.command, onToast);

    act(() => {
      void c.run(result.current);
    });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    expect(invokeMock.mock.calls.some(([cmd]) => cmd === c.command)).toBe(true);
    expect(onToast).not.toHaveBeenCalled();

    await act(async () => {
      resolveCmd()(WORKSPACE);
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    expect(onToast).toHaveBeenCalledWith(
      expect.stringContaining(c.expectedText),
      c.expectedTone
    );
  });

  it.each(CASES)("$name 失败时不弹成功提示，只弹错误并刷新工作区", async (c) => {
    const onToast = vi.fn<ToastFn>();
    const { result, invokeMock, rejectCmd } = await setupPendingCommand(c.command, onToast);

    act(() => {
      void c.run(result.current);
    });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    expect(invokeMock.mock.calls.some(([cmd]) => cmd === c.command)).toBe(true);
    expect(onToast).not.toHaveBeenCalled();

    await act(async () => {
      rejectCmd()(new Error("boom"));
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    const tones = onToast.mock.calls.map(([, tone]) => tone);
    expect(tones).not.toContain(c.expectedTone);
    expect(tones).toContain("error");
    expect(invokeMock.mock.calls.some(([cmd]) => cmd === "get_pool_workspace_state")).toBe(true);
  });
});
