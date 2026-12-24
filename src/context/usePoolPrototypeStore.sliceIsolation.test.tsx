// @vitest-environment jsdom
import React from "react";
import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invokeHolder = vi.hoisted(() => ({
  current: vi.fn() as ReturnType<typeof vi.fn>,
}));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) =>
    (invokeHolder.current as (...a: unknown[]) => unknown)(...args),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => {}),
}));

import {
  PoolPrototypeProvider,
  usePoolActions,
  usePoolBindings,
  usePoolGateway,
  usePoolPools,
  usePoolTraces,
  type PoolPrototypeActions,
} from "./usePoolPrototypeStore";
import { INITIAL_GATEWAY_STATE } from "../data/mockPoolData";
import type {
  AccountPool,
  AgentBinding,
  RoutingTraceItem,
  UpstreamAccountCandidate,
} from "../types/pool";

const PLAN: AccountPool = {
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
  createdAt: "2026-12-24T00:00:00Z",
};

const BINDING = {
  agentId: "dsh",
  name: "dsh",
  subtitle: "",
  protocol: "openai_chat",
  configPath: "",
  installed: true,
  running: false,
  version: "",
  status: "unbound",
  mountedPoolIds: [],
  defaultModelKey: null,
  options: {},
} as unknown as AgentBinding;

const TRACE = {
  id: "tr-1",
  timestamp: "00:00:00",
  agentId: "dsh",
  poolId: "pool-test",
  poolName: "测试方案",
  incomingProtocol: "openai_chat",
  upstreamProtocol: "openai_chat",
  requestedModel: "m",
  finalAccountLabel: "a",
  finalToolId: "workbuddy",
  finalModel: "m",
  status: "success",
  cacheAffinityHit: false,
  ttftMs: 1,
  totalTokens: 1,
  attempts: [],
} as RoutingTraceItem;

const POOLS = [PLAN];
const BINDINGS = [BINDING];
const CANDIDATES: UpstreamAccountCandidate[] = [];

function workspace(traces: RoutingTraceItem[]) {
  return {
    gateway: INITIAL_GATEWAY_STATE,
    pools: POOLS,
    candidates: CANDIDATES,
    agentBindings: BINDINGS,
    traces,
  };
}

/** 模拟 IPC 反序列化：每次响应都是全新对象/数组，即使内容未变。 */
function cloneWorkspace(traces: RoutingTraceItem[]) {
  return JSON.parse(JSON.stringify(workspace(traces))) as ReturnType<typeof workspace>;
}

function GatewayProbe({ onRender }: { onRender: () => void }) {
  usePoolGateway();
  onRender();
  return null;
}

function BindingsProbe({ onRender }: { onRender: () => void }) {
  usePoolBindings();
  onRender();
  return null;
}

function PoolsProbe({ onRender }: { onRender: () => void }) {
  usePoolPools();
  onRender();
  return null;
}

function TracesProbe({ onRender }: { onRender: () => void }) {
  usePoolTraces();
  onRender();
  return null;
}

function ActionsProbe({
  onRender,
  actionsRef,
}: {
  onRender: () => void;
  actionsRef: React.MutableRefObject<PoolPrototypeActions | null>;
}) {
  const actions = usePoolActions();
  actionsRef.current = actions;
  onRender();
  return null;
}

describe("工作区快照回流时的切片隔离", () => {
  beforeEach(() => {
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
  });

  afterEach(() => {
    cleanup();
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  it("仅 traces 变化时，gateway / bindings / pools / actions 订阅者不重渲", async () => {
    let currentTraces = [TRACE];
    invokeHolder.current = vi.fn(async (cmd: string) => {
      if (cmd === "get_pool_workspace_state") return cloneWorkspace(currentTraces);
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
      throw new Error(`unexpected command: ${cmd}`);
    });

    const gatewayRenders = vi.fn();
    const bindingsRenders = vi.fn();
    const poolsRenders = vi.fn();
    const tracesRenders = vi.fn();
    const actionsRenders = vi.fn();
    const actionsRef = { current: null as PoolPrototypeActions | null };

    render(
      <PoolPrototypeProvider>
        <GatewayProbe onRender={gatewayRenders} />
        <BindingsProbe onRender={bindingsRenders} />
        <PoolsProbe onRender={poolsRenders} />
        <TracesProbe onRender={tracesRenders} />
        <ActionsProbe onRender={actionsRenders} actionsRef={actionsRef} />
      </PoolPrototypeProvider>
    );

    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });

    const gatewayBefore = gatewayRenders.mock.calls.length;
    const bindingsBefore = bindingsRenders.mock.calls.length;
    const poolsBefore = poolsRenders.mock.calls.length;
    const tracesBefore = tracesRenders.mock.calls.length;
    const actionsBefore = actionsRenders.mock.calls.length;
    const actionsIdentity = actionsRef.current;

    // 内容完全相同的快照（但每次都是新反序列化引用）不应触发任何切片重渲
    await act(async () => {
      await actionsRef.current!.refreshWorkspace();
    });
    expect(tracesRenders.mock.calls.length).toBe(tracesBefore);
    expect(gatewayRenders.mock.calls.length).toBe(gatewayBefore);
    expect(bindingsRenders.mock.calls.length).toBe(bindingsBefore);
    expect(poolsRenders.mock.calls.length).toBe(poolsBefore);
    expect(actionsRenders.mock.calls.length).toBe(actionsBefore);

    currentTraces = [TRACE, { ...TRACE, id: "tr-2" }];
    await act(async () => {
      await actionsRef.current!.refreshWorkspace();
    });

    expect(tracesRenders.mock.calls.length).toBeGreaterThan(tracesBefore);
    expect(gatewayRenders.mock.calls.length).toBe(gatewayBefore);
    expect(bindingsRenders.mock.calls.length).toBe(bindingsBefore);
    expect(poolsRenders.mock.calls.length).toBe(poolsBefore);
    expect(actionsRenders.mock.calls.length).toBe(actionsBefore);
    expect(actionsRef.current).toBe(actionsIdentity);
  });
});
