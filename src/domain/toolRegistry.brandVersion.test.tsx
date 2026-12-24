// @vitest-environment jsdom
import { act, renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import {
  getApiProviderBrandVersion,
  getExposedVendorNameVersion,
  syncApiProviderBrandRegistry,
  syncExposedVendorNames,
  useApiProviderBrandVersion,
  useExposedVendorNameVersion,
} from "./toolRegistry";

describe("API 厂商品牌注册表版本号", () => {
  it("纯读版本号：每次同步递增", () => {
    const before = getApiProviderBrandVersion();
    syncApiProviderBrandRegistry([{ id: "api_custom", name: "A" }]);
    expect(getApiProviderBrandVersion()).toBe(before + 1);
  });

  it("内容未变时不递增版本号（渲染体里重复同步不触发订阅）", () => {
    syncApiProviderBrandRegistry([{ id: "api_custom", name: "Stable" }]);
    const before = getApiProviderBrandVersion();
    syncApiProviderBrandRegistry([{ id: "api_custom", name: "Stable" }]);
    expect(getApiProviderBrandVersion()).toBe(before);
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

describe("暴露模型厂商名映射版本号", () => {
  it("纯读版本号：内容变化时递增，内容不变时不递增", () => {
    syncExposedVendorNames({ codex_sub: "Codex" });
    const before = getExposedVendorNameVersion();

    syncExposedVendorNames({ codex_sub: "Codex" });
    expect(getExposedVendorNameVersion()).toBe(before);

    syncExposedVendorNames({ codex_sub: "Codex Pro" });
    expect(getExposedVendorNameVersion()).toBe(before + 1);
  });

  it("订阅者在映射变化后拿到新版本号（通知推迟到渲染之外）", async () => {
    const { result } = renderHook(() => useExposedVendorNameVersion());
    const before = result.current;

    act(() => {
      syncExposedVendorNames({ codex_sub: "Codex" });
    });
    // 通知走微任务，等一次微任务让订阅者完成重渲染。
    await act(async () => {
      await Promise.resolve();
    });

    expect(result.current).toBeGreaterThan(before);
  });
});
