import { describe, expect, it } from "vitest";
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
});
