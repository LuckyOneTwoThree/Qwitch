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
import { makeDefaultModelKey } from "../data/mockPoolData";
import type { AccountPool, AgentBinding } from "../types/pool";

function createWrapper(onToast = vi.fn()) {
  return function Wrapper({ children }: { children: React.ReactNode }) {
    return <PoolPrototypeProvider onToast={onToast}>{children}</PoolPrototypeProvider>;
  };
}

describe("usePoolPrototypeStore v2", () => {
  it("creates multi-model pools, enforces API Key T3 tier lock, mounts M:N agents, and cleans up on delete", () => {
    const onToast = vi.fn();
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(onToast),
    });

    const initialLen = result.current.pools.length;
    const candidateWb = result.current.candidates.find((c) => c.accountId === "acc-wb-1")!;
    const candidateApiKey = result.current.candidates.find(
      (c) => c.accountId === "acc-apikey-deepseek"
    )!;

    let createdId = "";
    act(() => {
      const created = result.current.createPool({
        name: "多模型专项池",
        description: "验证多选模型与梯队",
        sceneTag: "测试",
        strategy: "order",
        affinityMode: "auto_cache",
        skipActiveClientAccount: false,
        cooldownSeconds: 60,
        autoRefreshOn401: true,
        fallbackApiKeyEnabled: true,
        members: [
          {
            candidate: candidateWb,
            supportedModels: ["deepseek-v4-pro", "kimi-k3.1-pro"],
            tier: "t1_primary",
          },
          {
            candidate: candidateApiKey,
            supportedModels: ["deepseek-v4-pro", "glm-5.3"],
            tier: "t1_primary", // 应被强制锁回 t3_fallback
          },
        ],
      });
      createdId = created.id;
    });

    const createdPool = result.current.pools.find((p) => p.id === createdId)!;
    expect(result.current.pools.length).toBe(initialLen + 1);
    expect(createdPool.modelPolicies.map((m) => m.modelId)).toEqual(
      expect.arrayContaining(["deepseek-v4-pro", "kimi-k3.1-pro", "glm-5.3"])
    );
    expect(
      createdPool.members.find((m) => m.accountId === "acc-apikey-deepseek")?.tier
    ).toBe("t3_fallback");

    // 给已有成员切换支持模型（保留至少 1 个模型）
    const wbMemberId = createdPool.members[0].id;
    act(() => {
      result.current.togglePoolMemberModel(createdId, wbMemberId, "glm-5.3");
    });
    expect(
      result.current.pools
        .find((p) => p.id === createdId)!
        .members.find((m) => m.id === wbMemberId)?.supportedModels
    ).toContain("glm-5.3");

    // 多号池同时挂载至 Claude（保留原有挂载池）
    const claudeBeforeCount = result.current.agentBindings.find(
      (b) => b.agentId === "claude_desktop"
    )!.mountedPoolIds.length;
    act(() => {
      result.current.mountPoolToAgents(createdId, ["claude_desktop", "codex_desktop"]);
    });

    const claudeAfter = result.current.agentBindings.find(
      (b) => b.agentId === "claude_desktop"
    )!;
    expect(claudeAfter.mountedPoolIds.length).toBe(claudeBeforeCount + 1);
    expect(claudeAfter.mountedPoolIds).toContain(createdId);

    // 切换 Claude 默认模型
    const nextDefault = makeDefaultModelKey(createdId, "kimi-k3.1-pro");
    act(() => {
      result.current.setAgentDefaultModel("claude_desktop", nextDefault);
    });
    expect(
      result.current.agentBindings.find((b) => b.agentId === "claude_desktop")
        ?.defaultModelKey
    ).toBe(nextDefault);

    // 删除号池：Codex 归零解绑，Claude 保留其他已有号池并自动重新收敛默认模型
    act(() => {
      result.current.deletePool(createdId);
    });
    expect(result.current.pools.length).toBe(initialLen);
    expect(
      result.current.agentBindings.find((b) => b.agentId === "codex_desktop")
        ?.mountedPoolIds
    ).toEqual([]);
    expect(
      result.current.agentBindings.find((b) => b.agentId === "codex_desktop")?.status
    ).toBe("unbound");
    const claudeFinal = result.current.agentBindings.find(
      (b) => b.agentId === "claude_desktop"
    )!;
    expect(claudeFinal.mountedPoolIds).not.toContain(createdId);
    expect(claudeFinal.mountedPoolIds.length).toBe(claudeBeforeCount);
    expect(claudeFinal.defaultModelKey).not.toBe(nextDefault);
  });

  it("merges new models onto existing account members（码道只读凭据现在也可入池）", () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });

    const poolId = result.current.pools[0].id;
    // 按 id 取池：池数组的顺序可能因更新而变化，用下标会串池
    const poolById = () => result.current.pools.find((p) => p.id === poolId)!;
    const beforeLen = poolById().members.length;
    const wbPrimary = result.current.candidates.find((c) => c.accountId === "acc-wb-1")!;
    const readonlyCodeArts = result.current.candidates.find(
      (c) => c.accountId === "acc-codearts-1"
    )!;
    const wbAlreadyMember = poolById().members.some((m) => m.accountId === "acc-wb-1");

    // 码道现在由网关注入 AK/SK 签名直连，本机只读凭据也能入池（不再被拦截）
    act(() => {
      result.current.addMembersToPool(poolId, [
        { candidate: readonlyCodeArts, supportedModels: ["deepseek-v4.1-flash"], tier: "t2_backup" },
      ]);
    });
    expect(poolById().members.length).toBe(beforeLen + 1);
    expect(
      poolById().members.find((m) => m.accountId === "acc-codearts-1")?.supportedModels
    ).toContain("deepseek-v4.1-flash");

    // 为已在池的 WorkBuddy 主号追加 kimi-k3 模型（合并槽位而不是重复行）
    act(() => {
      result.current.addMembersToPool(poolId, [
        { candidate: wbPrimary, supportedModels: ["kimi-k3"], tier: "t1_primary" },
      ]);
    });
    expect(poolById().members.length).toBe(beforeLen + 1);
    expect(
      poolById().members.find((m) => m.accountId === "acc-wb-1")?.supportedModels
    ).toContain("kimi-k3");
    if (wbAlreadyMember) {
      // 同一账号再次加入只合并模型槽位，不新增成员
      expect(
        poolById().members.filter((m) => m.accountId === "acc-wb-1")
      ).toHaveLength(1);
    }
  });

  it("enforces strict model lock, intra-tool quota ordering, 429 cooldown failover, and session affinity", async () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });

    // 请求主力池的 kimi-k3.1-pro（仅 T1 WorkBuddy×2 支持；WorkBuddy 主号 73% 优先于 副号 62%）
    let cooledId = "";
    await act(async () => {
      const sim1 = await result.current.runPoolSimulation({
        agentId: "claude_desktop",
        poolId: "pool-coding-main",
        modelId: "kimi-k3.1-pro",
        prompt: "测试严格锁模 + 429 Failover",
        failureMode: "429_first",
        sessionKey: "session-alpha",
      });
      cooledId = sim1.cooledMemberId ?? "";
      expect(sim1.trace.status).toBe("failover_success");
      expect(sim1.trace.requestedModel).toBe("kimi-k3.1-pro");
      expect(sim1.trace.finalModel).toBe("kimi-k3.1-pro");
      expect(sim1.trace.attempts[0].accountLabel).toContain("WorkBuddy · 主号");
      expect(sim1.trace.attempts[1].accountLabel).toContain("WorkBuddy · 副号");
    });

    // 同会话连续发下一条请求：主号还在冷却，自动由 2 号通过 Prompt Cache 亲和直接命中
    await act(async () => {
      const sim2 = await result.current.runPoolSimulation({
        agentId: "claude_desktop",
        poolId: "pool-coding-main",
        modelId: "kimi-k3.1-pro",
        prompt: "继续追问同一上下文",
        failureMode: "none",
        sessionKey: "session-alpha",
      });
      expect(sim2.trace.status).toBe("success");
      expect(sim2.trace.cacheAffinityHit).toBe(true);
      expect(sim2.trace.finalAccountLabel).toContain("WorkBuddy · 副号");
    });

    // 若再给第 2 号也触发 429，严格锁模下绝不私自切到 MiniMax 或 DeepSeek，必须明确失败
    await act(async () => {
      const sim3 = await result.current.runPoolSimulation({
        agentId: "claude_desktop",
        poolId: "pool-coding-main",
        modelId: "kimi-k3.1-pro",
        prompt: "最后一个 kimi-k3.1-pro 账号也限流",
        failureMode: "429_first",
        sessionKey: "session-alpha",
      });
      expect(sim3.trace.status).toBe("failed");
      expect(sim3.trace.attempts[0].detail).toContain("严格锁模拒绝换模型");
    });

    // 清理冷却
    act(() => {
      result.current.clearMemberCooldown("pool-coding-main", cooledId);
    });
    expect(
      result.current.pools[0].members.find((m) => m.id === cooledId)?.cooldownUntilMs
    ).toBeUndefined();
  });

  it("supports explicit fallback model when explicitly configured by user", async () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });

    // 给 kimi-k3.1-pro 显式配置降级目标 deepseek-v4-pro
    act(() => {
      result.current.setPoolModelFallback(
        "pool-coding-main",
        "kimi-k3.1-pro",
        "deepseek-v4-pro"
      );
    });

    // 先对所有 kimi-k3.1-pro 账号注入 429
    const targetMembers = result.current.pools[0].members.filter((m) =>
      m.supportedModels.includes("kimi-k3.1-pro")
    );
    act(() => {
      for (const m of targetMembers) {
        result.current.injectMemberCooldown("pool-coding-main", m.id);
      }
    });

    // 再发请求，因显式配置了 fallbackModelId，允许安全降级到 deepseek-v4-pro
    await act(async () => {
      const res = await result.current.runPoolSimulation({
        agentId: "claude_desktop",
        poolId: "pool-coding-main",
        modelId: "kimi-k3.1-pro",
        prompt: "验证显式降级",
        failureMode: "none",
      });
      expect(res.trace.status).toBe("failover_success");
      expect(res.trace.requestedModel).toBe("kimi-k3.1-pro");
      expect(res.trace.finalModel).toBe("deepseek-v4-pro");
    });
  });

  it("supports agent-centric batch model selection, primary account promotion, quota sorting, and scoped simulation", async () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });

    // 为 Codex 桌面版一键全选 WorkBuddy 模型并清空后重新全选
    act(() => {
      result.current.selectAllAgentToolModels("codex_desktop", "workbuddy");
    });
    expect(
      result.current.getAgentToolEnabledModelIds("codex_desktop", "workbuddy").length
    ).toBeGreaterThanOrEqual(10);

    act(() => {
      result.current.clearAgentToolModels("codex_desktop", "workbuddy");
    });
    expect(
      result.current.getAgentToolEnabledModelIds("codex_desktop", "workbuddy")
    ).toEqual([]);

    act(() => {
      result.current.selectAllAgentToolModels("codex_desktop", "workbuddy");
    });
    const recModels = result.current.getAgentToolEnabledModelIds("codex_desktop", "workbuddy");
    expect(recModels.length).toBeGreaterThanOrEqual(10);

    // 调整同工具主备顺位：禁用跳过活跃号护栏，把低额度副号提为主号，并按额度重新排顺位
    act(() => {
      result.current.updateAgentToolRoutingOptions("codex_desktop", "workbuddy", {
        strategy: "order",
        skipActiveClientAccount: false,
      });
    });
    const beforeAccounts = result.current.getAgentToolAccounts("codex_desktop", "workbuddy");
    expect(beforeAccounts.length).toBeGreaterThanOrEqual(2);
    const secondAcc = beforeAccounts[1];

    act(() => {
      result.current.promoteAgentToolPrimaryAccount(
        "codex_desktop",
        "workbuddy",
        secondAcc.accountId
      );
    });
    const promotedAccounts = result.current.getAgentToolAccounts("codex_desktop", "workbuddy");
    expect(promotedAccounts[0].accountId).toBe(secondAcc.accountId);

    // 运行 scoped 请求 workbuddy/deepseek-v4-pro：必须仅在 WorkBuddy 内先打新主号、429 后切备用号
    const dedicatedPoolId = result.current.getAgentPrimaryPool("codex_desktop")!.id;
    await act(async () => {
      const sim = await result.current.runPoolSimulation({
        agentId: "codex_desktop",
        poolId: dedicatedPoolId,
        modelId: "workbuddy/deepseek-v4-pro",
        prompt: "测试同工具主备切备",
        failureMode: "429_first",
      });
      expect(sim.trace.status).toBe("failover_success");
      expect(sim.trace.attempts[0].toolId).toBe("workbuddy");
      expect(sim.trace.attempts[1].toolId).toBe("workbuddy");
      expect(sim.trace.attempts[0].accountLabel).toBe(secondAcc.label);
    });

    // 按额度自动重排并仅启用主号
    act(() => {
      result.current.sortAgentToolAccountsByQuota("codex_desktop", "workbuddy");
      result.current.setAllAgentToolAccountsEnabled("codex_desktop", "workbuddy", true);
    });
    const finalAccs = result.current.getAgentToolAccounts("codex_desktop", "workbuddy");
    expect(finalAccs[0].quotaPercent).toBeGreaterThanOrEqual(finalAccs[1].quotaPercent);
    expect(finalAccs[0].enabled).toBe(true);
    expect(finalAccs[1].enabled).toBe(false);
  });

  it("可以把一个 Agent 的模型方案复制或同步到其他 Agent", () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });

    act(() => {
      result.current.setAgentToolModels("dsh", "workbuddy", [
        "deepseek-v4-pro",
        "kimi-k3.1-pro",
      ]);
    });
    const source = result.current.getAgentToolEnabledModelIds("dsh", "workbuddy");
    expect(source).toHaveLength(2);
    // 模拟「刚挂载、还没配过」的 Agent
    act(() => {
      result.current.clearAgentToolModels("opencode", "workbuddy");
    });
    expect(result.current.getAgentToolEnabledModelIds("opencode", "workbuddy")).toEqual([]);

    // 新挂载的 Agent 直接复用 dsh 的方案：勾选集合 + 默认模型一起过去
    act(() => {
      result.current.setAgentDefaultToolModel("dsh", "workbuddy", "kimi-k3.1-pro");
    });
    const sourceDefault = result.current.agentBindings.find((b) => b.agentId === "dsh")
      ?.defaultModelKey;
    expect(sourceDefault).toContain("workbuddy/kimi-k3.1-pro");
    let copied = 0;
    act(() => {
      copied = result.current.copyAgentToolModelPlan("dsh", "opencode", "workbuddy");
    });
    expect(copied).toBe(2);
    expect(
      [...result.current.getAgentToolEnabledModelIds("opencode", "workbuddy")].sort()
    ).toEqual([...source].sort());
    expect(
      result.current.agentBindings.find((b) => b.agentId === "opencode")?.defaultModelKey
    ).toContain("workbuddy/kimi-k3.1-pro");

    // 来源没有为该工具勾选任何模型时不产生复制；同一个 Agent 自复制也无意义
    act(() => {
      result.current.clearAgentToolModels("opencode", "trae_cn");
    });
    expect(result.current.copyAgentToolModelPlan("opencode", "codex_desktop", "trae_cn")).toBe(0);
    expect(result.current.copyAgentToolModelPlan("dsh", "dsh", "workbuddy")).toBe(0);

    // 一键同步到全部：除来源外所有 Agent 都拿到同一份方案
    let synced = 0;
    act(() => {
      synced = result.current.syncAgentToolModelPlanToAllAgents("dsh", "workbuddy");
    });
    expect(synced).toBeGreaterThan(0);
    for (const binding of result.current.agentBindings) {
      if (binding.agentId === "dsh") continue;
      expect(
        result.current.getAgentToolEnabledModelIds(binding.agentId, "workbuddy").length
      ).toBe(2);
    }
  });

  it("可以一次性复制/同步某个 Agent 的全部订阅方案", () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });

    // 给 dsh 再补两个订阅，模拟「已经调好的一整套方案」
    act(() => {
      result.current.setAgentToolModels("dsh", "workbuddy", [
        "deepseek-v4-pro",
        "kimi-k3.1-pro",
      ]);
      result.current.setAgentToolModels("dsh", "trae_cn", ["doubao-seed-code"]);
    });
    const sourceTools = result.current.getAgentConfiguredToolIds("dsh");
    expect(sourceTools).toEqual(expect.arrayContaining(["workbuddy", "trae_cn"]));
    expect(sourceTools.length).toBeGreaterThan(1);

    // 一次性把所有订阅复制给 opencode（不用逐个工具点）
    let copiedTools = 0;
    act(() => {
      copiedTools = result.current.copyAgentAllToolModelPlans("dsh", "opencode");
    });
    expect(copiedTools).toBeGreaterThanOrEqual(2);
    expect(
      result.current.getAgentToolEnabledModelIds("opencode", "workbuddy").length
    ).toBe(2);
    expect(
      result.current.getAgentToolEnabledModelIds("opencode", "trae_cn").length
    ).toBe(1);

    // 一次性把所有订阅同步到其余全部 Agent
    let syncedAgents = 0;
    act(() => {
      syncedAgents = result.current.syncAllToolModelPlansToAllAgents("dsh");
    });
    expect(syncedAgents).toBe(result.current.agentBindings.length - 1);
    for (const binding of result.current.agentBindings) {
      if (binding.agentId === "dsh") continue;
      expect(
        result.current.getAgentToolEnabledModelIds(binding.agentId, "workbuddy").length
      ).toBe(2);
      expect(
        result.current.getAgentToolEnabledModelIds(binding.agentId, "trae_cn").length
      ).toBe(1);
    }
  });

  it("可以一次性把某个 Agent 全部订阅的账号顺位同步到其他 Agent", () => {
    const onToast = vi.fn();
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(onToast),
    });

    // dsh 上先造一份「非默认」的调度方案：workbuddy 把二号提为主号且只启用它
    act(() => {
      result.current.setAllAgentToolAccountsEnabled("dsh", "workbuddy", false);
    });
    const wbAccounts = result.current.getAgentToolAccounts("dsh", "workbuddy");
    expect(wbAccounts.length).toBeGreaterThan(1);
    act(() => {
      result.current.promoteAgentToolPrimaryAccount("dsh", "workbuddy", wbAccounts[1].accountId);
      result.current.setAllAgentToolAccountsEnabled("dsh", "workbuddy", true);
      result.current.setAllAgentToolAccountsEnabled("dsh", "trae_cn", true);
    });

    const scheduledTools = result.current.getAgentScheduledToolIds("dsh");
    expect(scheduledTools).toEqual(expect.arrayContaining(["workbuddy", "trae_cn"]));
    expect(scheduledTools.length).toBeGreaterThan(1);

    const snapshot = (agentId: string, toolId: string) =>
      result.current
        .getAgentToolAccounts(agentId, toolId)
        .map((a) => `${a.accountId}:${a.enabled ? 1 : 0}`);
    const wbSource = snapshot("dsh", "workbuddy");
    const traeSource = snapshot("dsh", "trae_cn");
    expect(wbSource[0].endsWith(":1")).toBe(true);
    expect(wbSource.slice(1).every((s) => s.endsWith(":0"))).toBe(true);

    // 单个目标：一次性复制全部订阅（不用逐个工具点）
    let copiedPlans = 0;
    act(() => {
      copiedPlans = result.current.copyAgentAllToolSchedules("dsh", "opencode");
    });
    expect(copiedPlans).toBeGreaterThanOrEqual(2);
    expect(snapshot("opencode", "workbuddy")).toEqual(wbSource);
    expect(snapshot("opencode", "trae_cn")).toEqual(traeSource);

    // 全部已绑定目标：一条批量命令覆盖所有订阅
    let syncedAgents = 0;
    act(() => {
      syncedAgents = result.current.syncAllToolSchedulesToAllAgents("dsh");
    });
    const boundTargets = result.current.agentBindings.filter(
      (b) => b.status !== "unbound" && b.agentId !== "dsh"
    );
    expect(syncedAgents).toBe(boundTargets.length);
    for (const binding of boundTargets) {
      expect(snapshot(binding.agentId, "workbuddy")).toEqual(wbSource);
      expect(snapshot(binding.agentId, "trae_cn")).toEqual(traeSource);
    }

    // 同一 Agent 自复制无意义，不产生写入也不弹成功提示
    onToast.mockClear();
    expect(result.current.copyAgentAllToolSchedules("dsh", "dsh")).toBe(0);
    expect(onToast).not.toHaveBeenCalled();
  });

  it("只同步账号顺位时不动目标 Agent 的整池策略，勾选后才覆盖", async () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });

    // 让 dsh 与 opencode 绑定到两个不同的方案，验证跨方案同步账号顺位时不覆盖策略
    await act(async () => {
      await result.current.createRoutingPlan("OpenCode 独立方案", {
        sourcePoolId: result.current.pools[0].id,
        bindToAgentId: "opencode",
      });
    });

    act(() => {
      result.current.updateAgentToolRoutingOptions("dsh", "workbuddy", {
        strategy: "quota_first",
        skipActiveClientAccount: true,
        cooldownSeconds: 300,
      });
      result.current.updateAgentToolRoutingOptions("opencode", "workbuddy", {
        strategy: "order",
        skipActiveClientAccount: false,
        cooldownSeconds: 30,
      });
    });
    const poolOf = (agentId: string) =>
      result.current.getAgentPrimaryPool(agentId);
    expect(poolOf("opencode")?.strategy).toBe("order");

    // 默认不携带策略：目标方案保持自己调好的 order / 30s
    act(() => {
      result.current.syncAllToolSchedulesToAllAgents("dsh");
    });
    expect(poolOf("opencode")?.strategy).toBe("order");
    expect(poolOf("opencode")?.cooldownSeconds).toBe(30);
    expect(poolOf("opencode")?.skipActiveClientAccount).toBe(false);

    // 显式勾选后才覆盖目标方案的整池策略
    act(() => {
      result.current.syncAllToolSchedulesToAllAgents("dsh", { includePoolPolicy: true });
    });
    expect(poolOf("opencode")?.strategy).toBe("quota_first");
    expect(poolOf("opencode")?.cooldownSeconds).toBe(300);
    expect(poolOf("opencode")?.skipActiveClientAccount).toBe(true);
  });

  it("只读码道账号会成为号池成员（签名上游可直接调度）", () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });

    const readonlyCodeArts = result.current.candidates.find(
      (c) => c.accountId === "acc-codearts-1"
    )!;
    expect(readonlyCodeArts.codeArtsMode).toBe("client_readonly");

    act(() => {
      result.current.setAgentToolModels("codex_desktop", "codearts", ["deepseek-v4.1-flash"]);
    });

    // 历史实现把只读凭据排除在号池之外，导致「点了没反应」；
    // 现在网关有码道签名上游，只读账号也会被物化进专属号池，勾选能落地。
    const pool = result.current.getAgentPrimaryPool("codex_desktop");
    expect(pool?.members.some((m) => m.accountId === "acc-codearts-1")).toBe(true);
  });

  it("解绑 Agent 绝不清空原方案，且新建空白方案绑定后不会携带其他方案的残留模型", async () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });

    act(() => {
      result.current.setAgentToolModels("mimo", "qoder_cn", ["qwen3.8-max"]);
    });
    const originalPlanId = result.current.getAgentPrimaryPool("mimo")!.id;
    expect(result.current.getAgentToolEnabledModelIds("mimo", "qoder_cn")).toEqual([
      "qwen3.8-max",
    ]);

    // 解绑 mimo：mimo 自身清空，但原方案内的模型配置必须完整保留
    act(() => {
      result.current.unbindAgent("mimo");
    });
    expect(result.current.getAgentToolEnabledModelIds("mimo", "qoder_cn")).toEqual([]);
    const stillIntact = result.current.pools.find((p) => p.id === originalPlanId)!;
    expect(stillIntact.modelPolicies.some((mp) => mp.modelId.includes("qwen3.8-max"))).toBe(true);

    // 创建空白方案并绑定给 mimo，仅勾选 workbuddy 1 个模型，其他工具保持为空
    await act(async () => {
      await result.current.createRoutingPlan("MiMo 空白方案", {
        bindToAgentId: "mimo",
      });
    });
    act(() => {
      result.current.setAgentToolModels("mimo", "workbuddy", ["deepseek-v4-pro"]);
    });

    expect(result.current.getAgentToolEnabledModelIds("mimo", "workbuddy")).toEqual([
      "deepseek-v4-pro",
    ]);
    expect(result.current.getAgentToolEnabledModelIds("mimo", "qoder_cn")).toEqual([]);
    expect(result.current.getAgentToolEnabledModelIds("mimo", "trae_cn")).toEqual([]);
    expect(result.current.getAgentToolEnabledModelIds("mimo", "minimax_code_cn")).toEqual([]);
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
      result.current.setAgentToolModels("dsh", "workbuddy", ["deepseek-v4-pro"]);
    });
    expect(result.current.getAgentToolEnabledModelIds("opencode", "workbuddy")).toEqual([
      "deepseek-v4-pro",
    ]);

    // 解绑 dsh 不影响 opencode 与共享方案
    act(() => {
      result.current.unbindAgent("dsh");
    });
    expect(result.current.getAgentToolEnabledModelIds("opencode", "workbuddy")).toEqual([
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
    expect(result.current.getAgentPrimaryPool("opencode")).toBeNull();
  });

  it("候选行（尚未入池账号）的启停切换立即生效：物化与停用发生在同一次 commit", () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });

    // 全新未绑定 Agent：专属号池尚未物化，调度列表里全部是候选行（cand- 前缀）
    const accsBefore = result.current.getAgentToolAccounts("codex_desktop", "workbuddy");
    const candidateRow = accsBefore.find((m) => m.id.startsWith("cand-"));
    expect(candidateRow).toBeTruthy();

    // 首次点击停用：行从 cand- 物化为 pm-，enabled 必须立即翻转（不要求点两次）
    act(() => {
      result.current.toggleAgentToolAccountEnabled(
        "codex_desktop",
        "workbuddy",
        candidateRow!.accountId
      );
    });
    const afterClick = result.current
      .getAgentToolAccounts("codex_desktop", "workbuddy")
      .find((m) => m.accountId === candidateRow!.accountId);
    expect(afterClick?.enabled).toBe(false);
    expect(afterClick?.id.startsWith("pm-")).toBe(true);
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

    // Clearing all models on the custom plan marks bound agents as unbound status
    act(() => {
      result.current.clearPlanToolModels(newPlanId, "codearts");
    });
    expect(result.current.getPlanToolEnabledModelIds(newPlanId, "codearts")).toEqual([]);
    const codexBinding = result.current.agentBindings.find(
      (b) => b.agentId === "codex_desktop"
    );
    expect(codexBinding?.status).toBe("unbound");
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
    expect(codexAfterModels?.status).toBe("unbound");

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
