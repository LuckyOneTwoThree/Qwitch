// @vitest-environment jsdom
import { act, renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import {
  getApiProviderBrandVersion,
  syncApiProviderBrandRegistry,
  useApiProviderBrandVersion,
} from "./toolRegistry";

describe("API 厂商品牌注册表版本号", () => {
  it("纯读版本号：每次同步递增", () => {
    const before = getApiProviderBrandVersion();
    syncApiProviderBrandRegistry([{ id: "api_custom", name: "A" }]);
    expect(getApiProviderBrandVersion()).toBe(before + 1);
  });

  it("订阅者在注册表同步后拿到新版本号（通知推迟到渲染之外）", async () => {
    const { result } = renderHook(() => useApiProviderBrandVersion());
    const before = result.current;

    act(() => {
      syncApiProviderBrandRegistry([{ id: "api_custom", name: "B" }]);
    });
    // 通知走微任务，等一次微任务让订阅者完成重渲染。
    await act(async () => {
      await Promise.resolve();
    });

    expect(result.current).toBeGreaterThan(before);
  });
});
