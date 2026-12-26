// @vitest-environment jsdom
import { act, renderHook } from "@testing-library/react";
import { useMemo } from "react";
import { describe, expect, it, vi } from "vitest";
import indexSource from "./index.ts?raw";
import { ensureLocaleLoaded, isLocaleLoaded, t } from "./index";

describe("词典按语种加载", () => {
  // 三份词典各约 190 kB，静态引入会让首屏（含托盘窗口）多解析两份用不到的语言。
  it("zh-TW / en 只能动态引入", () => {
    expect(indexSource).not.toContain('from "./locales/zh-TW"');
    expect(indexSource).not.toContain('from "./locales/en"');
    expect(indexSource).toContain('import("./locales/zh-TW")');
    expect(indexSource).toContain('import("./locales/en")');
  });

  it("zh-CN 始终随首屏加载，其余按需加载且重复调用幂等", async () => {
    expect(isLocaleLoaded("zh-CN")).toBe(true);
    await ensureLocaleLoaded("en");
    await ensureLocaleLoaded("en");
    expect(isLocaleLoaded("en")).toBe(true);
    expect(t("common.save", undefined, "en")).toMatch(/[A-Za-z]/);
  });

  it("语言包异步就位后 useI18n() 返回新的 t 引用，使 useMemo 重新计算", async () => {
    vi.resetModules();
    const freshI18n = await import("./index");
    expect(freshI18n.isLocaleLoaded("en")).toBe(false);

    const { result } = renderHook(() => {
      const { t: translate } = freshI18n.useI18n();
      const memoized = useMemo(() => translate("common.save"), [translate]);
      return { translate, memoized };
    });

    const firstT = result.current.translate;
    act(() => {
      freshI18n.setGlobalLocale("en", false);
    });
    const loadingT = result.current.translate;
    await act(async () => {
      await freshI18n.ensureLocaleLoaded("en");
    });

    expect(result.current.translate).not.toBe(firstT);
    expect(result.current.translate).not.toBe(loadingT);
    expect(result.current.memoized).toMatch(/[A-Za-z]/);
  });

  it("语言包加载失败时记录失败状态并通知订阅者，重试可恢复", async () => {
    vi.resetModules();
    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      vi.doMock("./locales/en", () => {
        throw new Error("chunk missing");
      });
      const freshI18n = await import("./index");
      const listener = vi.fn();
      freshI18n.subscribeLocale(listener);

      await freshI18n.ensureLocaleLoaded("en");

      expect(freshI18n.isLocaleLoadFailed("en")).toBe(true);
      expect(freshI18n.isLocaleLoaded("en")).toBe(false);
      expect(listener).toHaveBeenCalled();

      vi.doUnmock("./locales/en");
      await freshI18n.retryLocaleLoad("en");

      expect(freshI18n.isLocaleLoadFailed("en")).toBe(false);
      expect(freshI18n.isLocaleLoaded("en")).toBe(true);
      expect(freshI18n.t("common.save", undefined, "en")).toMatch(/[A-Za-z]/);
    } finally {
      errorSpy.mockRestore();
      vi.doUnmock("./locales/en");
    }
  });
});
