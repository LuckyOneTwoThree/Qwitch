// @vitest-environment jsdom
import React from "react";
import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
const invokeHolder = vi.hoisted(() => ({
  current: vi.fn() as ReturnType<typeof vi.fn>,
}));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => (invokeHolder.current as (...a: unknown[]) => unknown)(...args),
}));
import {
  PoolPrototypeProvider,
  usePoolPrototype,
} from "./usePoolPrototypeStore";
import { INITIAL_GATEWAY_STATE } from "../data/mockPoolData";

const EMPTY_WORKSPACE = {
  gateway: INITIAL_GATEWAY_STATE,
  pools: [],
  candidates: [],
  agentBindings: [],
  traces: [],
};

function createWrapper(onToast = vi.fn()) {
  return function Wrapper({ children }: { children: React.ReactNode }) {
    return <PoolPrototypeProvider onToast={onToast}>{children}</PoolPrototypeProvider>;
  };
}

function probeItem(overrides: Partial<{
  accountId: string;
  toolId: string;
  source: string;
  modelCount: number;
  error: string | null;
}> = {}) {
  return {
    accountId: "acc-1",
    toolId: "workbuddy",
    source: "live",
    modelCount: 12,
    error: null,
    ...overrides,
  };
}

describe("模型目录探测结果的如实反馈", () => {
  let invokeMock: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    // 标记为 Tauri 运行时，走真实命令分支
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    invokeMock = vi.fn(async (cmd: string) => {
      if (cmd === "get_pool_workspace_state") return EMPTY_WORKSPACE;
      if (cmd === "ensure_upstream_models_cmd") {
        return {
          probedCount: 0,
          skippedCount: 0,
          liveCount: 0,
          fallbackCount: 0,
          failedCount: 0,
        };
      }
      throw new Error(`unexpected command: ${cmd}`);
    });
    invokeHolder.current = invokeMock;
  });

  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  it("全部账号实时探测成功时才给成功提示", async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "get_pool_workspace_state") return EMPTY_WORKSPACE;
      if (cmd === "ensure_upstream_models_cmd") {
        return {
          probedCount: 0,
          skippedCount: 0,
          liveCount: 0,
          fallbackCount: 0,
          failedCount: 0,
        };
      }
      if (cmd === "refresh_upstream_models_cmd") {
        return {
          workspace: EMPTY_WORKSPACE,
          probedCount: 2,
          liveCount: 2,
          fallbackCount: 0,
          failedCount: 0,
          items: [probeItem(), probeItem({ accountId: "acc-2" })],
        };
      }
      throw new Error(`unexpected command: ${cmd}`);
    });

    const onToast = vi.fn();
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(onToast),
    });

    await act(async () => {
      await result.current.refreshUpstreamModels();
    });

    expect(onToast).toHaveBeenCalledTimes(1);
    const [message, tone] = onToast.mock.calls[0];
    expect(tone).toBe("success");
    expect(message).toContain("实时探测成功 2 个账号");
    // 旧实现的无条件成功文案必须消失
    expect(message).not.toContain("已完成全部上游账号真实模型目录探测");
  });

  it("存在回退账号时降级为警告并说明回退来源", async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "get_pool_workspace_state") return EMPTY_WORKSPACE;
      if (cmd === "ensure_upstream_models_cmd") {
        return {
          probedCount: 0,
          skippedCount: 0,
          liveCount: 0,
          fallbackCount: 0,
          failedCount: 0,
        };
      }
      if (cmd === "refresh_upstream_models_cmd") {
        return {
          workspace: EMPTY_WORKSPACE,
          probedCount: 2,
          liveCount: 1,
          fallbackCount: 1,
          failedCount: 0,
          items: [
            probeItem(),
            probeItem({
              accountId: "acc-2",
              toolId: "trae_cn",
              source: "catalog",
              modelCount: 8,
              error: "Trae CN 凭据缺少 access token",
            }),
          ],
        };
      }
      throw new Error(`unexpected command: ${cmd}`);
    });

    const onToast = vi.fn();
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(onToast),
    });

    await act(async () => {
      await result.current.refreshUpstreamModels();
    });

    const [message, tone] = onToast.mock.calls[0];
    expect(tone).toBe("warning");
    expect(message).toContain("实时探测成功 1 个账号");
    expect(message).toContain("回退内置目录 1 个账号");
    expect(message).toContain("缺少 access token");
  });

  it("全部失败时按错误提示，不给绿色成功", async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "get_pool_workspace_state") return EMPTY_WORKSPACE;
      if (cmd === "ensure_upstream_models_cmd") {
        return {
          probedCount: 0,
          skippedCount: 0,
          liveCount: 0,
          fallbackCount: 0,
          failedCount: 0,
        };
      }
      if (cmd === "refresh_upstream_models_cmd") {
        return {
          workspace: EMPTY_WORKSPACE,
          probedCount: 1,
          liveCount: 0,
          fallbackCount: 0,
          failedCount: 1,
          items: [
            probeItem({
              source: "catalog",
              modelCount: 0,
              error: "请求超时",
            }),
          ],
        };
      }
      throw new Error(`unexpected command: ${cmd}`);
    });

    const onToast = vi.fn();
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(onToast),
    });

    await act(async () => {
      await result.current.refreshUpstreamModels();
    });

    const [message, tone] = onToast.mock.calls[0];
    expect(tone).toBe("error");
    expect(message).toContain("失败 1 个账号");
  });

  it("探测失败原因是后端 ERR 码时渲染为本地化文案，不泄漏原始码", async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "get_pool_workspace_state") return EMPTY_WORKSPACE;
      if (cmd === "ensure_upstream_models_cmd") {
        return {
          probedCount: 0,
          skippedCount: 0,
          liveCount: 0,
          fallbackCount: 0,
          failedCount: 0,
        };
      }
      if (cmd === "refresh_upstream_models_cmd") {
        return {
          workspace: EMPTY_WORKSPACE,
          probedCount: 1,
          liveCount: 0,
          fallbackCount: 0,
          failedCount: 1,
          items: [
            probeItem({
              source: "catalog",
              modelCount: 0,
              error: "ERR_MODEL_DISCOVERY_API_KEY_REQUIRED",
            }),
          ],
        };
      }
      throw new Error(`unexpected command: ${cmd}`);
    });

    const onToast = vi.fn();
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(onToast),
    });

    await act(async () => {
      await result.current.refreshUpstreamModels();
    });

    const [message] = onToast.mock.calls[0];
    expect(message).toContain("请先输入或添加一把 API Key 再测试连接");
    expect(message).not.toContain("ERR_MODEL_DISCOVERY_API_KEY_REQUIRED");
  });

  it("启动时自动触发一次 TTL 感知的探测", async () => {
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });

    await waitFor(() => {
      const called = invokeMock.mock.calls.filter(
        ([cmd]) => cmd === "ensure_upstream_models_cmd"
      );
      expect(called.length).toBeGreaterThan(0);
    });

    // 自动探测静默：不产生任何 toast
    expect(result.current.isRefreshingModels).toBe(false);
  });

  it("Tauri 冷启动快照未返回前不暴露 Mock agentBindings", async () => {
    let resolveWorkspace!: (val: typeof EMPTY_WORKSPACE) => void;
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_pool_workspace_state") {
        return new Promise<typeof EMPTY_WORKSPACE>((resolve) => {
          resolveWorkspace = resolve;
        });
      }
      if (cmd === "ensure_upstream_models_cmd") {
        return Promise.resolve({
          probedCount: 0,
          skippedCount: 0,
          liveCount: 0,
          fallbackCount: 0,
          failedCount: 0,
        });
      }
      throw new Error(`unexpected command: ${cmd}`);
    });

    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });

    expect(result.current.isWorkspaceReady).toBe(false);
    expect(result.current.agentBindings).toEqual([]);

    await waitFor(() => {
      expect(resolveWorkspace).toBeTypeOf("function");
    });

    await act(async () => {
      resolveWorkspace(EMPTY_WORKSPACE);
    });
    await waitFor(() => {
      expect(result.current.isWorkspaceReady).toBe(true);
    });
  });

  it("ensureUpstreamModels 支持按 toolId 过滤探测且 applyAccountPresetModels 返回完整 Promise", async () => {
    let resolvePreset!: (val: typeof EMPTY_WORKSPACE) => void;
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_pool_workspace_state") {
        return Promise.resolve(EMPTY_WORKSPACE);
      }
      if (cmd === "ensure_upstream_models_cmd") {
        return Promise.resolve({
          probedCount: 1,
          skippedCount: 0,
          liveCount: 1,
          fallbackCount: 0,
          failedCount: 0,
        });
      }
      if (cmd === "apply_account_preset_models_cmd") {
        return new Promise<typeof EMPTY_WORKSPACE>((resolve) => {
          resolvePreset = resolve;
        });
      }
      throw new Error(`unexpected command: ${cmd}`);
    });

    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(),
    });
    await waitFor(() => {
      expect(result.current.isWorkspaceReady).toBe(true);
    });

    await act(async () => {
      await result.current.ensureUpstreamModels({ toolId: "codearts" });
    });

    expect(invokeMock).toHaveBeenCalledWith("ensure_upstream_models_cmd", {
      accountId: null,
      toolId: "codearts",
    });

    let settled = false;
    let pendingPromise!: Promise<void>;
    act(() => {
      pendingPromise = result.current.applyAccountPresetModels("acc-1").then(() => {
        settled = true;
      });
    });

    await waitFor(() => {
      expect(resolvePreset).toBeTypeOf("function");
    });
    expect(settled).toBe(false);

    await act(async () => {
      resolvePreset(EMPTY_WORKSPACE);
      await pendingPromise;
    });
    expect(settled).toBe(true);
  });

  it("按工具刷新时把 toolId 传给后端并按工具范围提示", async () => {
    invokeMock.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "get_pool_workspace_state") return EMPTY_WORKSPACE;
      if (cmd === "ensure_upstream_models_cmd") {
        return {
          probedCount: 0,
          skippedCount: 0,
          liveCount: 0,
          fallbackCount: 0,
          failedCount: 0,
        };
      }
      if (cmd === "refresh_upstream_models_cmd") {
        // 回归：调用方传的是工具 ID，后端按 tool_id 过滤；旧实现把它当 account_id 传，
        // 过滤不到任何账号，每次都弹「该账号缺少可用的访问凭据」。
        expect(args).toEqual({ accountId: null, toolId: "workbuddy" });
        return {
          workspace: EMPTY_WORKSPACE,
          probedCount: 1,
          liveCount: 1,
          fallbackCount: 0,
          failedCount: 0,
          noCredentialCount: 0,
          items: [probeItem()],
        };
      }
      throw new Error(`unexpected command: ${cmd}`);
    });

    const onToast = vi.fn();
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(onToast),
    });

    await act(async () => {
      await result.current.refreshUpstreamModels({ toolId: "workbuddy" });
    });

    const [message, tone] = onToast.mock.calls[0];
    expect(tone).toBe("success");
    expect(message).toContain("该工具模型目录");
  });

  it("没有匹配账号时提示没有可探测账号，而不是缺少凭据", async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "get_pool_workspace_state") return EMPTY_WORKSPACE;
      if (cmd === "ensure_upstream_models_cmd") {
        return {
          probedCount: 0,
          skippedCount: 0,
          liveCount: 0,
          fallbackCount: 0,
          failedCount: 0,
        };
      }
      if (cmd === "refresh_upstream_models_cmd") {
        return {
          workspace: EMPTY_WORKSPACE,
          probedCount: 0,
          liveCount: 0,
          fallbackCount: 0,
          failedCount: 0,
          noCredentialCount: 0,
          items: [],
        };
      }
      throw new Error(`unexpected command: ${cmd}`);
    });

    const onToast = vi.fn();
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(onToast),
    });

    await act(async () => {
      await result.current.refreshUpstreamModels({ toolId: "workbuddy" });
    });

    const [message, tone] = onToast.mock.calls[0];
    expect(tone).toBe("warning");
    expect(message).toContain("没有可探测的账号");
    expect(message).not.toContain("缺少可用的访问凭据");
  });

  it("匹配到账号但缺少凭据时仍提示缺少可用访问凭据", async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "get_pool_workspace_state") return EMPTY_WORKSPACE;
      if (cmd === "ensure_upstream_models_cmd") {
        return {
          probedCount: 0,
          skippedCount: 0,
          liveCount: 0,
          fallbackCount: 0,
          failedCount: 0,
        };
      }
      if (cmd === "refresh_upstream_models_cmd") {
        return {
          workspace: EMPTY_WORKSPACE,
          probedCount: 0,
          liveCount: 0,
          fallbackCount: 0,
          failedCount: 0,
          noCredentialCount: 1,
          items: [],
        };
      }
      throw new Error(`unexpected command: ${cmd}`);
    });

    const onToast = vi.fn();
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(onToast),
    });

    await act(async () => {
      await result.current.refreshUpstreamModels({ accountId: "acc-1" });
    });

    const [message, tone] = onToast.mock.calls[0];
    expect(tone).toBe("warning");
    expect(message).toContain("该账号");
    expect(message).toContain("缺少可用的访问凭据");
  });

  it("提示同时给出账号数与去重后的模型数，避免把账号数误读成模型数", async () => {
    const modelIds = [
      "glm-5.3-flash",
      "deepseek-v4.1-flash-1017",
      "kimi-k3.1-pro",
      "kimi-k3",
    ];
    const workspace = {
      ...EMPTY_WORKSPACE,
      candidates: [1, 2, 3].map((i) => ({
        accountId: `acc-${i}`,
        toolId: "codearts",
        label: `码道-${i}`,
        uidMasked: "***",
        channel: "subscription",
        defaultModels: [],
        modelOptions: modelIds.map((id) => ({
          id,
          displayName: id,
          vendorWireId: id,
          family: "x",
          source: "client",
        })),
        defaultTier: "t1_primary",
        quotaPercent: 0,
        quotaText: "",
        accountStatus: "active",
      })),
    };
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "get_pool_workspace_state") return workspace;
      if (cmd === "ensure_upstream_models_cmd") {
        return {
          probedCount: 0,
          skippedCount: 0,
          liveCount: 0,
          fallbackCount: 0,
          failedCount: 0,
        };
      }
      if (cmd === "refresh_upstream_models_cmd") {
        return {
          workspace,
          probedCount: 3,
          liveCount: 0,
          fallbackCount: 0,
          failedCount: 0,
          noCredentialCount: 0,
          items: [
            probeItem({ accountId: "acc-1", toolId: "codearts", source: "client" }),
            probeItem({ accountId: "acc-2", toolId: "codearts", source: "client" }),
            probeItem({ accountId: "acc-3", toolId: "codearts", source: "client" }),
          ],
        };
      }
      throw new Error(`unexpected command: ${cmd}`);
    });

    const onToast = vi.fn();
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(onToast),
    });

    await act(async () => {
      await result.current.refreshUpstreamModels({ toolId: "codearts" });
    });

    const [message] = onToast.mock.calls[0];
    expect(message).toContain("该工具模型目录");
    expect(message).toContain("从本机客户端读到 3 个账号");
    expect(message).toContain("共 4 个模型");
  });
});
