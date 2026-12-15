import { describe, expect, it } from "vitest";
import { localizeCompatIssue, shouldDiscloseCompatIssue } from "./compatIssue";
import { zhCN } from "../i18n/locales/zh-CN";
import { zhTW } from "../i18n/locales/zh-TW";
import { en } from "../i18n/locales/en";
import compatSource from "../../src-tauri/src/plugins/compat.rs?raw";
import type { CompatibilityIssue } from "../types/plugin";

function issue(partial: Partial<CompatibilityIssue>): CompatibilityIssue {
  return {
    severity: "warning",
    code: "MISSING_THINKING",
    title: "后端原文标题",
    detail: "后端原文细节",
    ...partial,
  };
}

const DICTS = { "zh-CN": zhCN, "zh-TW": zhTW, en } as Record<
  string,
  Record<string, string>
>;

describe("localizeCompatIssue", () => {
  it("按当前语种渲染 title / detail，未命中的占位符不残留", () => {
    const source = issue({
      code: "NO_PROTOCOL_BRIDGE",
      severity: "blocker",
      title: "缺少协议桥接路径",
      detail: "入口协议与出口协议之间没有可用的内核 IR 转换路径。",
      suggestion: "请升级 Qwitch 内核",
      params: { ingress: "openai_chat", egress: "anthropic_messages" },
    });

    const rendered = localizeCompatIssue(source, "en");
    expect(rendered.title).toBe("No protocol bridge available");
    expect(rendered.detail).toContain("Chat");
    expect(rendered.detail).toContain("Anthropic");
    expect(rendered.detail).not.toMatch(/[{}]/);
    expect(rendered.detail).not.toBe(source.detail);
  });

  it("后端没有 suggestion 的 code 不会凭空多出一句建议", () => {
    const rendered = localizeCompatIssue(
      issue({ code: "MISSING_THINKING", suggestion: undefined }),
      "en"
    );
    expect(rendered.suggestion).toBeUndefined();
  });

  it("词典未登记的 code 一律回落后端原文（外部插件自造 code）", () => {
    const source = issue({
      code: "SOME_FUTURE_CODE",
      title: "外部插件标题",
      detail: "外部插件细节",
    });
    const rendered = localizeCompatIssue(source, "en");
    expect(rendered.title).toBe("外部插件标题");
    expect(rendered.detail).toBe("外部插件细节");
  });

  it("每个 Rust 侧 code 都有三语 title / detail，且英文不含中文", () => {
    const codes = new Set(
      [...compatSource.matchAll(/code: "([A-Z_]+)"/g)].map((m) => m[1])
    );
    expect(codes.size).toBeGreaterThanOrEqual(15);
    for (const code of codes) {
      for (const [locale, dict] of Object.entries(DICTS)) {
        for (const field of ["title", "detail"] as const) {
          const key = `compat.issue.${code.toLowerCase()}.${field}`;
          const value = dict[key];
          expect(value, `${locale} 缺少 ${key}`).toBeTruthy();
          if (locale === "en") expect(value).not.toMatch(/[\u4e00-\u9fa5]/);
        }
      }
    }
  });

  it("Rust 侧每个 auto_shaped code 都被显式判定过是否披露", () => {
    // 新增 auto_shaped 诊断时，前端必须来这里决定「披露 / 不披露」，
    // 否则用户会看到「协议兼容」而不知道体验已经变形。
    const autoShaped = [
      ...compatSource.matchAll(
        /severity: IssueSeverity::AutoShaped,\s*code: "([A-Z_]+)"/g
      ),
    ].map((m) => m[1]);
    expect(autoShaped.length).toBeGreaterThan(0);
    for (const code of autoShaped) {
      expect(
        shouldDiscloseCompatIssue({ severity: "auto_shaped", code, title: "", detail: "" }),
        `${code} 需要在 DISCLOSED_AUTO_SHAPED 里显式决定`
      ).toBe(true);
    }
  });

  it("自动整形里纯实现细节不披露，阻塞项一律披露", () => {
    expect(
      shouldDiscloseCompatIssue({
        severity: "auto_shaped",
        code: "AUTO_SHAPE_REQUIRES_INSTRUCTIONS",
        title: "",
        detail: "",
      })
    ).toBe(false);
    expect(
      shouldDiscloseCompatIssue({
        severity: "blocker",
        code: "MISSING_TOOLS",
        title: "",
        detail: "",
      })
    ).toBe(true);
  });
});
