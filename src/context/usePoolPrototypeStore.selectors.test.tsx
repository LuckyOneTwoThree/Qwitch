// @vitest-environment jsdom
import React from "react";
import { act, cleanup, render, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  PoolPrototypeProvider,
  usePoolActions,
  usePoolGateway,
  usePoolGetters,
  usePoolModelRefresh,
  usePoolPools,
  usePoolPrototype,
  usePoolTraces,
  type PoolPrototypeActions,
  type PoolPrototypeGetters,
} from "./usePoolPrototypeStore";
import type { AccountPool } from "../types/pool";

afterEach(cleanup);

function GatewayProbe({ onRender }: { onRender: () => void }) {
  usePoolGateway();
  onRender();
  return null;
}

function TracesProbe({ onRender }: { onRender: () => void }) {
  usePoolTraces();
  onRender();
  return null;
}

function PoolsProbe({
  onRender,
  poolsRef,
}: {
  onRender: () => void;
  poolsRef: React.MutableRefObject<AccountPool[] | null>;
}) {
  const { pools } = usePoolPools();
  poolsRef.current = pools;
  onRender();
  return null;
}

function ModelRefreshProbe({ onRender }: { onRender: () => void }) {
  usePoolModelRefresh();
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

function GettersProbe({
  gettersRef,
}: {
  gettersRef: React.MutableRefObject<PoolPrototypeGetters | null>;
}) {
  gettersRef.current = usePoolGetters();
  return null;
}

describe("usePoolPrototypeStore 切片订阅", () => {
  it("traces 变化只重渲 traces 订阅者，不重渲 gateway / actions / modelRefresh 订阅者", async () => {
    const gatewayRenders = vi.fn();
    const tracesRenders = vi.fn();
    const actionsRenders = vi.fn();
    const modelRefreshRenders = vi.fn();
    const poolsRef = { current: null as AccountPool[] | null };
    const actionsRef = { current: null as PoolPrototypeActions | null };

    render(
      <PoolPrototypeProvider>
        <GatewayProbe onRender={gatewayRenders} />
        <TracesProbe onRender={tracesRenders} />
        <PoolsProbe onRender={vi.fn()} poolsRef={poolsRef} />
        <ModelRefreshProbe onRender={modelRefreshRenders} />
        <ActionsProbe onRender={actionsRenders} actionsRef={actionsRef} />
      </PoolPrototypeProvider>
    );

    expect(gatewayRenders).toHaveBeenCalledTimes(1);
    expect(tracesRenders).toHaveBeenCalledTimes(1);
    expect(actionsRenders).toHaveBeenCalledTimes(1);
    expect(modelRefreshRenders).toHaveBeenCalledTimes(1);
    const actionsBefore = actionsRef.current;
    const poolId = poolsRef.current?.[0]?.id;
    expect(poolId).toBeTruthy();

    await act(async () => {
      await actionsRef.current!.runPoolSimulation({
        agentId: "codex_desktop",
        poolId: poolId!,
        modelId: "workbuddy/deepseek-v4-pro",
        prompt: "切片订阅隔离测试",
        failureMode: "none",
      });
    });

    expect(tracesRenders.mock.calls.length).toBeGreaterThan(1);
    expect(gatewayRenders).toHaveBeenCalledTimes(1);
    expect(actionsRenders).toHaveBeenCalledTimes(1);
    expect(modelRefreshRenders).toHaveBeenCalledTimes(1);
    expect(actionsRef.current).toBe(actionsBefore);
  });

  it("pools 变化不重渲 traces 订阅者，且 getters 身份随 pools 更新", async () => {
    const tracesRenders = vi.fn();
    const poolsRenders = vi.fn();
    const poolsRef = { current: null as AccountPool[] | null };
    const actionsRef = { current: null as PoolPrototypeActions | null };
    const gettersRef = { current: null as PoolPrototypeGetters | null };

    render(
      <PoolPrototypeProvider>
        <TracesProbe onRender={tracesRenders} />
        <PoolsProbe onRender={poolsRenders} poolsRef={poolsRef} />
        <ActionsProbe onRender={vi.fn()} actionsRef={actionsRef} />
        <GettersProbe gettersRef={gettersRef} />
      </PoolPrototypeProvider>
    );

    expect(tracesRenders).toHaveBeenCalledTimes(1);
    expect(poolsRenders).toHaveBeenCalledTimes(1);
    const gettersBefore = gettersRef.current;
    const enabledBefore = gettersBefore?.getPlanToolEnabledModelIds;

    await act(async () => {
      await actionsRef.current!.createRoutingPlan("切片隔离测试方案");
    });

    expect(poolsRenders.mock.calls.length).toBeGreaterThan(1);
    expect(tracesRenders).toHaveBeenCalledTimes(1);
    expect(gettersRef.current).not.toBe(gettersBefore);
    expect(gettersRef.current?.getPlanToolEnabledModelIds).not.toBe(enabledBefore);
  });

  it("usePoolPrototype 兼容旧调用方，仍返回完整上下文值", () => {
    const wrapper = ({ children }: { children: React.ReactNode }) => (
      <PoolPrototypeProvider>{children}</PoolPrototypeProvider>
    );
    const { result } = renderHook(() => usePoolPrototype(), { wrapper });
    expect(result.current.pools.length).toBeGreaterThan(0);
    expect(result.current.candidates.length).toBeGreaterThan(0);
    expect(typeof result.current.toggleGateway).toBe("function");
    expect(typeof result.current.getPlanToolEnabledModelIds).toBe("function");
    expect(typeof result.current.getAgentToolModelOptions).toBe("function");
  });
});
