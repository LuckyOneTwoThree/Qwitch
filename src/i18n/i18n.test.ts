// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { zhCN } from "./locales/zh-CN";
import { zhTW } from "./locales/zh-TW";
import { en } from "./locales/en";
import {
  formatDateTime,
  formatNumber,
  formatTime,
  getResolvedLocale,
  normalizeLocalePreference,
  resolveLocale,
  setGlobalLocale,
  t,
} from "./index";

function extractPlaceholders(text: string): string[] {
  const matches = text.match(/\{([a-zA-Z0-9_]+)\}/g) ?? [];
  return [...new Set(matches)].sort();
}

afterEach(() => {
  setGlobalLocale("zh-CN", false);
});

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

  it("keeps the Vitest system fallback deterministic and normalizes bad preferences", () => {
    // 测试环境没有显式 localStorage 时，system 固定回落 zh-CN，
    // 避免宿主机语言让既有中文断言随机失败。
    setGlobalLocale("system", false);
    expect(getResolvedLocale()).toBe("zh-CN");

    expect(normalizeLocalePreference("fr-FR")).toBe("system");
    expect(normalizeLocalePreference(undefined)).toBe("system");
    expect(normalizeLocalePreference("en")).toBe("en");
  });

  it("formats numbers and dates according to the resolved locale", () => {
    expect(formatNumber(1234567.89, { notation: "compact" }, "en")).toBe("1.2M");
    expect(formatNumber(1234567.89, { notation: "compact" }, "zh-CN")).toBe("123万");
    expect(formatNumber(1234567.89, { notation: "compact" }, "zh-TW")).toBe("123萬");

    const sample = new Date(2026, 11, 1, 13, 5);
    expect(formatTime(sample, { hour: "2-digit", minute: "2-digit" }, "en")).toBe("01:05 PM");
    expect(formatTime(sample, { hour: "2-digit", minute: "2-digit" }, "zh-CN")).toBe("13:05");

    const dateOptions: Intl.DateTimeFormatOptions = {
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
    };
    expect(formatDateTime(sample, dateOptions, "en")).toBe("12/01/2026");
    expect(formatDateTime(sample, dateOptions, "zh-CN")).toBe("2026/12/01");
  });

  it("falls back safely when a message key or date is invalid", () => {
    // 运行期即使拿到字典里不存在的键，也只回显键名，不抛异常。
    expect(t("missing.runtimeKey" as Parameters<typeof t>[0])).toBe("missing.runtimeKey");
    expect(formatTime("not-a-date")).toBe("");
    expect(formatDateTime(Number.NaN)).toBe("");
  });

  it("keeps en.ts free of unintended CJK characters", () => {
    const allowedSelfNames = new Set([
      "settings.general.languageZhCN",
      "settings.general.languageZhTW",
    ]);
    for (const [key, value] of Object.entries(en)) {
      if (allowedSelfNames.has(key)) continue;
      expect(value, `en.${key} unexpectedly contains CJK characters`).not.toMatch(/[\u4e00-\u9fff]/);
    }
  });
});
