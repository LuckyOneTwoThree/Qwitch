// @vitest-environment jsdom
import React from "react";
import { act, renderHook } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import {
  DEFAULT_PLAN_ID,
  PoolPrototypeProvider,
  reapplyPendingModelWrites,
  resolveBindingStatusAfterModelChange,
  usePoolPrototype,
} from "./usePoolPrototypeStore";
import type { AccountPool, AgentBinding } from "../types/pool";

function createWrapper(onToast = vi.fn()) {
  return function Wrapper({ children }: { children: React.ReactNode }) {
    return <PoolPrototypeProvider onToast={onToast}>{children}</PoolPrototypeProvider>;
  };
}

/** 旧用例按 Agent 调调度，现在统一按「方案」：从 Agent 绑定里取它当前挂载的方案 ID。 */
function planIdOf(
  result: { current: { agentBindings: Array<{ agentId: string; mountedPoolIds: string[] }> } },
  agentId: string
): string {
  return result.current.agentBindings.find((b) => b.agentId === agentId)?.mountedPoolIds[0] ?? "";
}

describe("usePoolPrototypeStore v2", () => {
  it("supports agent-centric batch model selection, primary account promotion, quota sorting, and scoped simulation", async () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });

    // 现在每个 Agent 必须显式绑定方案：旧用例依赖的「隐式专属池」已随方案制度移除
    await act(async () => {
      await result.current.createRoutingPlan("Codex 调度测试方案", {
        bindToAgentId: "codex_desktop",
      });
    });

    // 为 Codex 桌面版一键全选 WorkBuddy 模型并清空后重新全选
    act(() => {
      result.current.selectAllPlanToolModels(planIdOf(result, "codex_desktop"), "workbuddy");
    });
    expect(
      result.current.getPlanToolEnabledModelIds(planIdOf(result, "codex_desktop"), "workbuddy").length
    ).toBeGreaterThanOrEqual(10);

    act(() => {
      result.current.clearPlanToolModels(planIdOf(result, "codex_desktop"), "workbuddy");
    });
    expect(
      result.current.getPlanToolEnabledModelIds(planIdOf(result, "codex_desktop"), "workbuddy")
    ).toEqual([]);

    act(() => {
      result.current.selectAllPlanToolModels(planIdOf(result, "codex_desktop"), "workbuddy");
    });
    const recModels = result.current.getPlanToolEnabledModelIds(planIdOf(result, "codex_desktop"), "workbuddy");
    expect(recModels.length).toBeGreaterThanOrEqual(10);

    // 调整同工具主备顺位：禁用跳过活跃号护栏，把低额度副号提为主号，并按额度重新排顺位
    act(() => {
      result.current.updatePlanToolRoutingOptions(planIdOf(result, "codex_desktop"), "workbuddy", {
        strategy: "order",
        skipActiveClientAccount: false,
      });
    });
    const beforeAccounts = result.current.getPlanToolAccounts(planIdOf(result, "codex_desktop"), "workbuddy");
    expect(beforeAccounts.length).toBeGreaterThanOrEqual(2);
    const secondAcc = beforeAccounts[1];

    act(() => {
      result.current.promotePlanToolPrimaryAccount(planIdOf(result, "codex_desktop"), "workbuddy", secondAcc.accountId);
    });
    const promotedAccounts = result.current.getPlanToolAccounts(planIdOf(result, "codex_desktop"), "workbuddy");
    expect(promotedAccounts[0].accountId).toBe(secondAcc.accountId);

    // 运行 scoped 请求 workbuddy/deepseek-v4-pro：必须仅在 WorkBuddy 内先打新主号、429 后切备用号
    const dedicatedPoolId = result.current.pools.find((p) => p.id === planIdOf(result, "codex_desktop"))!.id;
    await act(async () => {
      const sim = await result.current.runPoolSimulation({
        agentId: "codex_desktop",
        poolId: dedicatedPoolId,
        modelId: "workbuddy/deepseek-v4-pro",
        prompt: "测试同工具主备切备",
        failureMode: "429_first",
      });
      expect(sim?.trace.status).toBe("failover_success");
      expect(sim?.trace.attempts[0].toolId).toBe("workbuddy");
      expect(sim?.trace.attempts[1].toolId).toBe("workbuddy");
      expect(sim?.trace.attempts[0].accountLabel).toBe(secondAcc.label);
    });

    // 按额度自动重排并仅启用主号
    act(() => {
      result.current.sortPlanToolAccountsByQuota(planIdOf(result, "codex_desktop"), "workbuddy");
      result.current.setAllPlanToolAccountsEnabled(planIdOf(result, "codex_desktop"), "workbuddy", "primary_only");
    });
    const finalAccs = result.current.getPlanToolAccounts(planIdOf(result, "codex_desktop"), "workbuddy");
    expect(finalAccs[0].quotaPercent).toBeGreaterThanOrEqual(finalAccs[1].quotaPercent);
    expect(finalAccs[0].enabled).toBe(true);
    expect(finalAccs[1].enabled).toBe(false);
  });it("只读码道账号会成为号池成员（签名上游可直接调度）", async () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });

    // 现在每个 Agent 必须显式绑定方案：旧用例依赖的「隐式专属池」已随方案制度移除
    await act(async () => {
      await result.current.createRoutingPlan("Codex 调度测试方案", {
        bindToAgentId: "codex_desktop",
      });
    });

    const readonlyCodeArts = result.current.candidates.find(
      (c) => c.accountId === "acc-codearts-1"
    )!;
    expect(readonlyCodeArts.codeArtsMode).toBe("client_readonly");

    act(() => {
      result.current.setPlanToolModels(planIdOf(result, "codex_desktop"), "codearts", ["deepseek-v4.1-flash"]);
    });

    // 历史实现把只读凭据排除在号池之外，导致「点了没反应」；
    // 现在网关有码道签名上游，只读账号也会被物化进专属号池，勾选能落地。
    const pool = result.current.pools.find((p) => p.id === planIdOf(result, "codex_desktop")) ?? null;
    expect(pool?.members.some((m) => m.accountId === "acc-codearts-1")).toBe(true);
  });

  it("解绑 Agent 绝不清空原方案，且新建空白方案绑定后不会携带其他方案的残留模型", async () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });

    let originalPlanId = "";
    await act(async () => {
      const created = await result.current.createRoutingPlan("MiMo 原方案", {
        bindToAgentId: "mimo",
      });
      originalPlanId = created!.id;
    });
    act(() => {
      result.current.setPlanToolModels(originalPlanId, "qoder_cn", ["qwen3.8-max"]);
    });
    expect(result.current.getPlanToolEnabledModelIds(planIdOf(result, "mimo"), "qoder_cn")).toEqual([
      "qwen3.8-max",
    ]);

    // 解绑 mimo：mimo 自身清空，但原方案内的模型配置必须完整保留
    act(() => {
      result.current.unbindAgent("mimo");
    });
    expect(result.current.getPlanToolEnabledModelIds(planIdOf(result, "mimo"), "qoder_cn")).toEqual([]);
    const stillIntact = result.current.pools.find((p) => p.id === originalPlanId)!;
    expect(stillIntact.modelPolicies.some((mp) => mp.modelId.includes("qwen3.8-max"))).toBe(true);

    // 创建空白方案并绑定给 mimo，仅勾选 workbuddy 1 个模型，其他工具保持为空
    await act(async () => {
      await result.current.createRoutingPlan("MiMo 空白方案", {
        bindToAgentId: "mimo",
      });
    });
    act(() => {
      result.current.setPlanToolModels(planIdOf(result, "mimo"), "workbuddy", ["deepseek-v4-pro"]);
    });

    expect(result.current.getPlanToolEnabledModelIds(planIdOf(result, "mimo"), "workbuddy")).toEqual([
      "deepseek-v4-pro",
    ]);
    expect(result.current.getPlanToolEnabledModelIds(planIdOf(result, "mimo"), "qoder_cn")).toEqual([]);
    expect(result.current.getPlanToolEnabledModelIds(planIdOf(result, "mimo"), "trae_cn")).toEqual([]);
    expect(result.current.getPlanToolEnabledModelIds(planIdOf(result, "mimo"), "minimax_code_cn")).toEqual([]);
  });

  it("支持创建多方案、多 Agent 共享方案联动、重命名与默认方案删除保护", async () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });

    let sharedPlanId = "";
    await act(async () => {
      const created = await result.current.createRoutingPlan("省钱日常", {
        bindToAgentId: "dsh",
      });
      sharedPlanId = created!.id;
    });

    act(() => {
      result.current.bindAgentToPlan("opencode", sharedPlanId);
    });
    expect(result.current.getPlanBoundAgents(sharedPlanId).map((b) => b.agentId)).toEqual(
      expect.arrayContaining(["dsh", "opencode"])
    );

    // 在 dsh 下为共享方案开启模型，opencode 立即看到同一模型
    act(() => {
      result.current.setPlanToolModels(planIdOf(result, "dsh"), "workbuddy", ["deepseek-v4-pro"]);
    });
    expect(result.current.getPlanToolEnabledModelIds(planIdOf(result, "opencode"), "workbuddy")).toEqual([
      "deepseek-v4-pro",
    ]);

    // 解绑 dsh 不影响 opencode 与共享方案
    act(() => {
      result.current.unbindAgent("dsh");
    });
    expect(result.current.getPlanToolEnabledModelIds(planIdOf(result, "opencode"), "workbuddy")).toEqual([
      "deepseek-v4-pro",
    ]);

    // 重命名方案
    act(() => {
      result.current.renameRoutingPlan(sharedPlanId, "轻量日常");
    });
    expect(result.current.pools.find((p) => p.id === sharedPlanId)?.name).toBe("轻量日常");

    // 默认方案不可删除，普通自定义方案可删除并自动解绑引用它的 Agent
    const countBefore = result.current.pools.length;
    act(() => {
      result.current.deletePool(DEFAULT_PLAN_ID);
    });
    expect(result.current.pools.length).toBe(countBefore);

    act(() => {
      result.current.deletePool(sharedPlanId);
    });
    expect(result.current.pools.some((p) => p.id === sharedPlanId)).toBe(false);
    expect(result.current.pools.find((p) => p.id === planIdOf(result, "opencode")) ?? null).toBeNull();
  });

  it("删除方案提示本地化方案名，不泄漏原始 ERR 码", async () => {
    const onToast = vi.fn();
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(onToast),
    });
    let planId = "";
    await act(async () => {
      const created = await result.current.createRoutingPlan("ERR_POOL_AGENT_PLAN_NAME|Codex");
      planId = created!.id;
    });
    onToast.mockClear();
    await act(async () => {
      await result.current.deletePool(planId);
    });
    const [message] = onToast.mock.calls[0];
    expect(message).toContain("Codex 方案");
    expect(message).not.toContain("ERR_");
  });
});

describe("未落库模型勾选的重放", () => {
  const makePool = (): AccountPool => ({
    id: "pool-1",
    slug: "opencode",
    name: "OpenCode 池",
    description: "",
    sceneTag: "测试",
    enabled: true,
    strategy: "order",
    affinityMode: "auto_cache",
    skipActiveClientAccount: false,
    cooldownSeconds: 60,
    autoRefreshOn401: true,
    fallbackApiKeyEnabled: true,
    modelPolicies: [],
    members: [
      {
        id: "pm-1",
        accountId: "acc-wb-1",
        toolId: "workbuddy",
        label: "WB",
        uidMasked: "wb****1",
        supportedModels: [],
        tier: "t1_primary",
        channel: "opencode_bridge",
        enabled: true,
        priority: 1,
        quotaPercent: 100,
        quotaText: "",
      },
    ],
    todayRequests: 0,
    todayFailovers: 0,
    cacheHitRate: 0,
    createdAt: "",
  });

  const makeBinding = (): AgentBinding =>
    ({
      agentId: "opencode",
      name: "opencode",
      subtitle: "",
      protocol: "openai_chat",
      configPath: "",
      installed: true,
      running: false,
      version: "",
      status: "bound",
      mountedPoolIds: ["pool-1"],
      defaultModelKey: null,
      options: {},
    }) as unknown as AgentBinding;

  it("后端快照回流后，尚未落库的勾选不能被抹掉", () => {
    // 复现：勾选模型后 250ms 防抖窗口内，一次 workspace 刷新把乐观更新整份覆盖。
    // 修复前这里会得到空列表（第一次点击被静默丢弃且永不下发）。
    const pending = new Map([
      [
        "opencode:workbuddy",
        {
          agentId: "opencode" as const,
          toolId: "workbuddy",
          modelIds: ["hy4flash-free", "kimi-k3.1-pro"],
          defaultModelKey: null,
          message: "",
        },
      ],
    ]);
    const out = reapplyPendingModelWrites([makePool()], [makeBinding()], pending);
    const member = out[0].members.find((m) => m.toolId === "workbuddy");
    expect(member?.supportedModels).toEqual([
      "workbuddy/hy4flash-free",
      "workbuddy/kimi-k3.1-pro",
    ]);
    expect(out[0].modelPolicies.map((p) => p.modelId)).toEqual(
      expect.arrayContaining(["workbuddy/hy4flash-free", "workbuddy/kimi-k3.1-pro"])
    );
  });

  it("没有待写入内容时快照原样保留", () => {
    const pool = makePool();
    const out = reapplyPendingModelWrites([pool], [makeBinding()], new Map());
    expect(out).toEqual([pool]);
  });
});

describe("改了模型方案之后的 Agent 绑定状态", () => {
  it("客户端在跑且改动需要重启才生效时，必须标成「待重启生效」", () => {
    // 回归：旧实现把「原状态是 drifted」当成「一定不用重启」，
    // 直接判成 bound —— 用户以为改动已经落地，运行中的客户端却还在用旧配置，
    // 表现就是「勾了没反应」。
    expect(
      resolveBindingStatusAfterModelChange({
        status: "drifted",
        running: true,
        requiresRestartOnGatewayChange: true,
      })
    ).toBe("needs_restart");
    expect(
      resolveBindingStatusAfterModelChange({
        status: "bound",
        running: true,
        requiresRestartOnGatewayChange: true,
      })
    ).toBe("needs_restart");
  });

  it("客户端没在跑、或改动不需要重启时，才是 bound", () => {
    expect(
      resolveBindingStatusAfterModelChange({
        status: "drifted",
        running: false,
        requiresRestartOnGatewayChange: true,
      })
    ).toBe("bound");
    expect(
      resolveBindingStatusAfterModelChange({
        status: "bound",
        running: true,
        requiresRestartOnGatewayChange: false,
      })
    ).toBe("bound");
    expect(
      resolveBindingStatusAfterModelChange({
        status: "bound",
        running: true,
        requiresRestartOnGatewayChange: undefined,
      })
    ).toBe("bound");
  });
});

describe("Direct plan-level model & account scheduling methods", () => {
  it("setPlanToolModels updates target plan models and fans out to bound agents without affecting unbound agents", async () => {
    const { renderHook, act } = await import("@testing-library/react");
    const { PoolPrototypeProvider, usePoolPrototype, DEFAULT_PLAN_ID } = await import(
      "./usePoolPrototypeStore"
    );

    const wrapper = ({ children }: { children: React.ReactNode }) => (
      <PoolPrototypeProvider>{children}</PoolPrototypeProvider>
    );
    const { result } = renderHook(() => usePoolPrototype(), { wrapper });

    // Create a custom plan and bind codex_desktop to it
    let newPlanId = "";
    await act(async () => {
      const created = await result.current.createRoutingPlan("方案-直编测试", {
        sourcePoolId: null,
        bindToAgentId: "codex_desktop",
      });
      newPlanId = created?.id ?? "";
    });
    expect(newPlanId).toBeTruthy();
    expect(result.current.getPlanToolEnabledModelIds(newPlanId, "codearts")).toEqual([]);

    const defaultModelsBefore = result.current.getPlanToolEnabledModelIds(
      DEFAULT_PLAN_ID,
      "codearts"
    );

    // Directly enable models on the custom plan
    act(() => {
      result.current.setPlanToolModels(newPlanId, "codearts", ["deepseek-v3.2"]);
    });
    expect(result.current.getPlanToolEnabledModelIds(newPlanId, "codearts")).toEqual([
      "deepseek-v3.2",
    ]);
    expect(result.current.getPlanConfiguredToolIds(newPlanId)).toContain("codearts");

    // Default plan remains untouched by custom plan edits
    expect(
      result.current.getPlanToolEnabledModelIds(DEFAULT_PLAN_ID, "codearts")
    ).toEqual(defaultModelsBefore);

    // Update routing strategy and primary account directly on the custom plan
    act(() => {
      result.current.updatePlanToolRoutingOptions(newPlanId, "codearts", {
        strategy: "quota_first",
        cooldownSeconds: 300,
      });
    });
    const updatedPlan = result.current.pools.find((p) => p.id === newPlanId);
    expect(updatedPlan?.strategy).toBe("quota_first");
    expect(updatedPlan?.cooldownSeconds).toBe(300);

    const accounts = result.current.getPlanToolAccounts(newPlanId, "codearts");
    if (accounts.length >= 2) {
      const secondAccId = accounts[1].accountId;
      act(() => {
        result.current.promotePlanToolPrimaryAccount(newPlanId, "codearts", secondAccId);
      });
      const afterPromote = result.current.getPlanToolAccounts(newPlanId, "codearts");
      expect(afterPromote[0].accountId).toBe(secondAccId);
    }

    // Clearing all models on the custom plan marks bound agents as paused_empty_plan status
    act(() => {
      result.current.clearPlanToolModels(newPlanId, "codearts");
    });
    expect(result.current.getPlanToolEnabledModelIds(newPlanId, "codearts")).toEqual([]);
    const codexBinding = result.current.agentBindings.find(
      (b) => b.agentId === "codex_desktop"
    );
    expect(codexBinding?.status).toBe("paused_empty_plan");
  });

  it("clearPlanConfig supports models-only and full config reset while preserving plan and bindings", async () => {
    const wrapper = ({ children }: { children: React.ReactNode }) => (
      <PoolPrototypeProvider>{children}</PoolPrototypeProvider>
    );
    const { result } = renderHook(() => usePoolPrototype(), { wrapper });

    let planId = "";
    await act(async () => {
      const created = await result.current.createRoutingPlan("待清空测试方案", {
        sourcePoolId: null,
        bindToAgentId: "codex_desktop",
      });
      planId = created?.id ?? "";
    });
    expect(planId).toBeTruthy();

    act(() => {
      result.current.setPlanToolModels(planId, "codearts", ["deepseek-v3.2"]);
      result.current.setPlanToolModels(planId, "workbuddy", ["glm-5"]);
      result.current.updatePlanToolRoutingOptions(planId, "codearts", {
        strategy: "quota_first",
        skipActiveClientAccount: false,
        cooldownSeconds: 180,
      });
    });

    const accounts = result.current.getPlanToolAccounts(planId, "codearts");
    if (accounts.length > 0) {
      act(() => {
        result.current.togglePlanToolAccountEnabled(planId, "codearts", accounts[0].accountId);
      });
    }

    // 1) scope = "models": clears models across ALL tools, keeps routing strategy/account schedule & agent binding
    act(() => {
      result.current.clearPlanConfig(planId, "models");
    });

    expect(result.current.getPlanToolEnabledModelIds(planId, "codearts")).toEqual([]);
    expect(result.current.getPlanToolEnabledModelIds(planId, "workbuddy")).toEqual([]);
    const afterModelsClear = result.current.pools.find((p) => p.id === planId);
    expect(afterModelsClear?.strategy).toBe("quota_first");
    expect(afterModelsClear?.skipActiveClientAccount).toBe(false);
    expect(afterModelsClear?.cooldownSeconds).toBe(180);
    const codexAfterModels = result.current.agentBindings.find(
      (b) => b.agentId === "codex_desktop"
    );
    expect(codexAfterModels?.mountedPoolIds).toContain(planId);
    expect(codexAfterModels?.defaultModelKey).toBeNull();
    expect(codexAfterModels?.status).toBe("paused_empty_plan");

    // 2) scope = "all": clears models AND resets strategy/cooldown/member enabled flags while keeping plan & binding
    act(() => {
      result.current.setPlanToolModels(planId, "workbuddy", ["glm-5"]);
      result.current.clearPlanConfig(planId, "all");
    });

    expect(result.current.getPlanToolEnabledModelIds(planId, "workbuddy")).toEqual([]);
    const afterAllClear = result.current.pools.find((p) => p.id === planId);
    expect(afterAllClear?.strategy).toBe("order");
    expect(afterAllClear?.skipActiveClientAccount).toBe(true);
    expect(afterAllClear?.cooldownSeconds).toBe(60);
    expect(afterAllClear?.members.every((m) => m.enabled)).toBe(true);
    expect(result.current.getPlanBoundAgents(planId).map((a) => a.agentId)).toContain(
      "codex_desktop"
    );
  });
});
