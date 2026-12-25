// @vitest-environment jsdom
import React from "react";
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invokeHolder = vi.hoisted(() => ({
  current: vi.fn() as ReturnType<typeof vi.fn>,
}));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => (invokeHolder.current as (...a: unknown[]) => unknown)(...args),
}));

import { PoolPrototypeProvider, usePoolPrototype } from "./usePoolPrototypeStore";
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

describe("clearAllAgentWiring 失败条目本地化", () => {
  let invokeMock: ReturnType<typeof vi.fn>;

  beforeEach(() => {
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

  it("把 agent_id: ERR_... 中的错误码渲染为本地化文案", async () => {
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
      if (cmd === "clear_all_agent_wiring_cmd") {
        return {
          workspace: EMPTY_WORKSPACE,
          cleared: [],
          failed: ["dsh: ERR_WIRING_PRE_OP_READ_FAILED|permission denied"],
        };
      }
      throw new Error(`unexpected command: ${cmd}`);
    });

    const onToast = vi.fn();
    const { result } = renderHook(() => usePoolPrototype(), {
      wrapper: createWrapper(onToast),
    });

    await act(async () => {
      result.current.clearAllAgentWiring("restore", false);
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    const [message] = onToast.mock.calls[onToast.mock.calls.length - 1];
    expect(message).toContain("dsh: 读取操作前配置失败：permission denied");
    expect(message).not.toContain("ERR_");
  });
});
