// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { zhCN } from "./locales/zh-CN";
import { zhTW } from "./locales/zh-TW";
import { en } from "./locales/en";
import { resolveLocale, setGlobalLocale, t } from "./index";

function extractPlaceholders(text: string): string[] {
  const matches = text.match(/\{([a-zA-Z0-9_]+)\}/g) ?? [];
  return [...new Set(matches)].sort();
}

describe("i18n dictionaries & engine", () => {
  it("keeps zh-CN, zh-TW, and en keys 100% aligned with non-empty values", () => {
    const baseKeys = Object.keys(zhCN).sort();
    expect(Object.keys(zhTW).sort()).toEqual(baseKeys);
    expect(Object.keys(en).sort()).toEqual(baseKeys);

    const optionalEmptyInEn = new Set(["dashboard.kpiUnitCount", "ledger.selectedUnit"]);
    for (const key of baseKeys as Array<keyof typeof zhCN>) {
      expect(zhCN[key].trim().length, `zh-CN missing value for ${key}`).toBeGreaterThan(0);
      expect(zhTW[key].trim().length, `zh-TW missing value for ${key}`).toBeGreaterThan(0);
      if (!optionalEmptyInEn.has(key)) {
        expect(en[key].trim().length, `en missing value for ${key}`).toBeGreaterThan(0);
      }

      const expectedVars = extractPlaceholders(zhCN[key]);
      expect(extractPlaceholders(zhTW[key]), `zh-TW vars mismatch on ${key}`).toEqual(expectedVars);
      expect(extractPlaceholders(en[key]), `en vars mismatch on ${key}`).toEqual(expectedVars);
    }
  });

  it("resolves system locale accurately across zh-CN, zh-TW, zh-HK, and en", () => {
    expect(resolveLocale("zh-CN", "en-US")).toBe("zh-CN");
    expect(resolveLocale("zh-TW", "en-US")).toBe("zh-TW");
    expect(resolveLocale("en", "zh-CN")).toBe("en");

    expect(resolveLocale("system", "zh-CN")).toBe("zh-CN");
    expect(resolveLocale("system", "zh-SG")).toBe("zh-CN");
    expect(resolveLocale("system", "zh-TW")).toBe("zh-TW");
    expect(resolveLocale("system", "zh-HK")).toBe("zh-TW");
    expect(resolveLocale("system", "zh-MO")).toBe("zh-TW");
    expect(resolveLocale("system", "zh-Hant")).toBe("zh-TW");
    expect(resolveLocale("system", "en-US")).toBe("en");
    expect(resolveLocale("system", "ja-JP")).toBe("en");
  });

  it("switches global locale and updates html lang attribute", () => {
    setGlobalLocale("en", false);
    expect(document.documentElement.lang).toBe("en");
    expect(t("common.save")).toBe("Save");

    setGlobalLocale("zh-TW", false);
    expect(document.documentElement.lang).toBe("zh-TW");
    expect(t("common.save")).toBe("儲存");

    setGlobalLocale("zh-CN", false);
    expect(document.documentElement.lang).toBe("zh-CN");
    expect(t("common.save")).toBe("保存");
  });
});
