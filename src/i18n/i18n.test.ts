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
  tn,
} from "./index";
import { localizeBackendError } from "./backendErrors";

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
      "onboarding.langZhCNShort",
      "onboarding.langZhTWShort",
    ]);
    for (const [key, value] of Object.entries(en)) {
      if (allowedSelfNames.has(key)) continue;
      expect(value, `en.${key} unexpectedly contains CJK characters`).not.toMatch(/[\u4e00-\u9fff]/);
    }
  });

  it("keeps en.ts free of full-width punctuation and CJK punctuation", () => {
    // 全角括号/顿号拼进英文界面会直接显形（如 "Confirm X Pool Mount（My Pool）"），
    // 这类字符必须在词典层挡住，而不是靠组件里逐处分支。
    for (const [key, value] of Object.entries(en)) {
      expect(value, `en.${key} contains full-width punctuation`).not.toMatch(
        /[\u3000-\u303f\uff01-\uff5e]/
      );
    }
  });

  it("uses a single ellipsis glyph across all three dictionaries", () => {
    // 进行中文案统一用 …（U+2026），不要混用三个句点，否则同一批状态文案视觉不齐。
    for (const [locale, dict] of [
      ["zh-CN", zhCN],
      ["zh-TW", zhTW],
      ["en", en],
    ] as const) {
      for (const [key, value] of Object.entries(dict)) {
        expect(value, `${locale}.${key} still uses "..." instead of "…"`).not.toContain("...");
      }
    }
  });

  it("localizes brand name and tagline for every built-in plugin", () => {
    // 回归护栏：2026-12-05 插件架构重构新增 6 个 ingress Agent 时漏补词典键，
    // 导致英文界面直接显示 manifest 里的中文名与中文标语。
    // ID 列表需与 src-tauri/src/providers/mod.rs::ALL 及 plugins/ingress 注册表保持一致。
    const BUILTIN_PLUGIN_IDS = [
      "trae_cn",
      "workbuddy",
      "workbuddy_ai",
      "qoder_cn",
      "minimax_code_cn",
      "lobsterai",
      "doubaowork",
      "codearts",
      "codex_sub",
      "github_copilot",
      "claude_sub",
      "dsh",
      "opencode",
      "codex_desktop",
      "claude_desktop",
      "mimo",
      "claude_code",
      "minimax_code",
      "zcode",
      "hermes",
    ];
    // 这些插件的 manifest 名本身是中文，缺 name 键会让英文界面直接显示中文品牌名；
    // 其余插件 manifest 名已是英文（Trae CN / WorkBuddy …），可不补 name。
    const CJK_MANIFEST_NAME = new Set([
      "lobsterai",
      "doubaowork",
      "codearts",
      "codex_desktop",
      "claude_desktop",
    ]);
    const suffixOf = (id: string) =>
      id.replace(/_([a-z0-9])/g, (_, ch: string) => ch.toUpperCase());

    for (const id of BUILTIN_PLUGIN_IDS) {
      const suffix = suffixOf(id);
      const fields = CJK_MANIFEST_NAME.has(id)
        ? (["name", "short", "tagline"] as const)
        : (["short", "tagline"] as const);
      for (const field of fields) {
        const key = `tools.${suffix}.${field}` as keyof typeof zhCN;
        for (const [locale, dict] of [
          ["zh-CN", zhCN],
          ["zh-TW", zhTW],
          ["en", en],
        ] as const) {
          expect(
            dict[key]?.trim().length ?? 0,
            `${locale} missing tools.${suffix}.${field} for builtin plugin ${id}`
          ).toBeGreaterThan(0);
        }
      }
    }
  });

  it("localizes every pool strategy used by the simulation selector", () => {
    // 与 src/types/pool.ts::PoolStrategy 保持一致。动态 key 不走 t() 的类型检查，
    // 策略改名后必须在这里第一时间报错，否则界面会显示裸 key。
    const POOL_STRATEGIES = ["quota_first", "drain", "order", "round_robin"] as const;
    for (const strategy of POOL_STRATEGIES) {
      const key = `sim.strategyShort.${strategy}` as keyof typeof zhCN;
      for (const [locale, dict] of [
        ["zh-CN", zhCN],
        ["zh-TW", zhTW],
        ["en", en],
      ] as const) {
        expect(
          dict[key]?.trim().length ?? 0,
          `${locale} missing sim.strategyShort.${strategy}`
        ).toBeGreaterThan(0);
      }
    }
  });

  it("localizes every settings tab label and description", () => {
    // 与 src/pages/dashboard/SettingsView.tsx::SettingsTabId 保持一致。
    const SETTINGS_TABS = ["general", "automation", "clients", "plugins", "about"] as const;
    for (const tab of SETTINGS_TABS) {
      for (const suffix of ["", "Desc"]) {
        const key = `settings.tab.${tab}${suffix}` as keyof typeof zhCN;
        for (const [locale, dict] of [
          ["zh-CN", zhCN],
          ["zh-TW", zhTW],
          ["en", en],
        ] as const) {
          expect(
            dict[key]?.trim().length ?? 0,
            `${locale} missing settings.tab.${tab}${suffix}`
          ).toBeGreaterThan(0);
        }
      }
    }
  });

  it("selects singular and plural forms via tn()", () => {
    setGlobalLocale("en", false);
    expect(tn("ledger.totalCount", 1)).toBe("1 account");
    expect(tn("ledger.totalCount", 2)).toBe("2 accounts");
    expect(tn("api.modelsCount", 1)).toBe("1 model");
    expect(tn("api.modelsCount", 3)).toBe("3 models");

    setGlobalLocale("zh-CN", false);
    expect(tn("ledger.totalCount", 1)).toBe("共 1 个账号");
    expect(tn("ledger.totalCount", 2)).toBe("共 2 个账号");
  });

  it("keeps English copy free of CJK except language names", () => {
    const allow = new Set([
      "settings.general.languageZhCN",
      "settings.general.languageZhTW",
      "onboarding.langZhCNShort",
      "onboarding.langZhTWShort",
    ]);
    const offenders = Object.entries(en)
      .filter(([key, value]) => !allow.has(key) && /[\u4e00-\u9fff]/.test(value))
      .map(([key]) => key);
    expect(offenders).toEqual([]);
  });

  it("uses traditional Chinese glossary terms in zh-TW", () => {
    // 高置信度简体/大陆术语；发现即说明该条翻译漏改。
    const FORBIDDEN = [
      "账号",
      "插件",
      "网关",
      "设置",
      "默认",
      "网络",
      "保存",
      "加载",
      "删除",
      "创建",
      "错误",
      "日志",
      "客户端",
      "路径",
      "配置",
      "显式",
    ];
    const offenders: string[] = [];
    for (const [key, value] of Object.entries(zhTW)) {
      for (const term of FORBIDDEN) {
        if (value.includes(term)) offenders.push(`${key}: ${term}`);
      }
    }
    expect(offenders).toEqual([]);
  });

  describe("backend error codes (ERR_CODE|detail)", () => {
    it("renders registered codes in the active locale", () => {
      setGlobalLocale("en", false);
      expect(localizeBackendError("ERR_APP_STATE_NOT_READY")).toBe(
        "App state is not ready, please try again shortly"
      );
      expect(localizeBackendError("ERR_LOGS_READ_TASK_FAILED|permission denied")).toBe(
        "Failed to read logs: permission denied"
      );

      setGlobalLocale("zh-CN", false);
      expect(localizeBackendError("ERR_LOGS_READ_TASK_FAILED|permission denied")).toBe(
        "读取日志任务失败：permission denied"
      );

      setGlobalLocale("zh-TW", false);
      expect(localizeBackendError("ERR_APP_STATE_NOT_READY")).toContain("應用程式狀態");
    });

    it("localizes the OAuth IPC event codes (previously raw Chinese toasts)", () => {
      setGlobalLocale("en", false);
      expect(localizeBackendError("ERR_OAUTH_TOOL_MISMATCH|expected=workbuddy;actual=qoder")).toBe(
        "Authorization returned a mismatched tool type: expected=workbuddy;actual=qoder"
      );
      expect(localizeBackendError("ERR_OAUTH_INVALID_UID")).toContain("invalid account UID");
      expect(localizeBackendError("ERR_OAUTH_SAVE_FAILED|disk full")).toBe(
        "Failed to save the account: disk full"
      );

      setGlobalLocale("zh-CN", false);
      expect(localizeBackendError("ERR_OAUTH_INVALID_UID")).toContain("UID 无效");
    });

    it("accepts Error instances and strips the Error: prefix from ERR codes", () => {
      setGlobalLocale("en", false);
      expect(localizeBackendError(new Error("ERR_APP_STATE_NOT_READY"))).toBe(
        "App state is not ready, please try again shortly"
      );
      expect(localizeBackendError("Error: ERR_APP_STATE_NOT_READY")).toBe(
        "App state is not ready, please try again shortly"
      );
    });

    it("passes through legacy Chinese text, unknown codes, and empty input", () => {
      setGlobalLocale("en", false);
      // 改造前的旧后端（或第三方插件自造文案）：必须原样透出，不能露出裸码
      expect(localizeBackendError("某个旧的中文错误")).toBe("某个旧的中文错误");
      // 未登记的错误码：同样原样返回，方便排障
      expect(localizeBackendError("ERR_NOT_REGISTERED_YET|ctx")).toBe("ERR_NOT_REGISTERED_YET|ctx");
      // 空值 / 纯细节
      expect(localizeBackendError("")).toBe("");
      expect(localizeBackendError("no prefix at all")).toBe("no prefix at all");
    });

    it("keeps detail when the template has no {detail} slot", () => {
      setGlobalLocale("en", false);
      expect(localizeBackendError("ERR_LOGS_EXPORT_EMPTY|stale")).toBe(
        "Nothing to export in the current view: stale"
      );
    });

    it("localizes unified adapter errors by code and drops the Chinese raw text", () => {
      setGlobalLocale("en", false);
      const raw = "ERR_UNIFIED_AUTH_EXPIRED|凭据已过期，请重新授权";
      const rendered = localizeBackendError(raw);
      expect(rendered).toBe("Your session expired; sign in again");
      // 英文句子不允许夹后端中文原文
      expect(rendered).not.toMatch(/[\u4e00-\u9fff]/);

      setGlobalLocale("zh-CN", false);
      expect(localizeBackendError(raw)).toBe("登录态已失效，需要重新授权");

      // 未登记的 unified 码原样透出，方便排障
      setGlobalLocale("en", false);
      expect(localizeBackendError("ERR_UNIFIED_NOT_A_CODE|x")).toBe("ERR_UNIFIED_NOT_A_CODE|x");
    });

    it("prefers specific registered ERR_* codes nested inside ERR_UNIFIED_*", () => {
      const nested = "ERR_UNIFIED_AUTH_EXPIRED|ERR_CLAUDE_SUB_NOT_SIGNED_IN";

      setGlobalLocale("zh-CN", false);
      const zhMsg = localizeBackendError(nested);
      expect(zhMsg).toContain("Claude Code");
      expect(zhMsg).toContain("claude");

      setGlobalLocale("en", false);
      const enMsg = localizeBackendError(nested);
      expect(enMsg).toContain("Claude Code");
      expect(enMsg).toContain("claude");
      expect(enMsg).not.toMatch(/[\u4e00-\u9fff]/);
    });

    it("splits adjacent nested codes so day/streak suffixes survive", () => {
      setGlobalLocale("zh-CN", false);
      expect(
        localizeBackendError(
          "ERR_LOBSTERAI_CLAIM_WITH_DAY|ERR_LOBSTERAI_CLAIM_SUCCESS|5ERR_LOBSTERAI_CLAIM_DAY|3/30"
        )
      ).toBe("每日签到成功 +5 积分（第 3/30 天）");
      expect(
        localizeBackendError(
          "ERR_LOBSTERAI_CLAIM_WITH_STREAK|ERR_LOBSTERAI_CLAIM_SUCCESS|5ERR_LOBSTERAI_CLAIM_STREAK|3"
        )
      ).toBe("每日签到成功 +5 积分（已连续 3 天）");
      expect(
        localizeBackendError("ERR_LOBSTERAI_CLAIM_COMPLETED_WITH_DAY|3/30")
      ).toBe("每日签到已完成（第 3/30 天）");
      expect(
        localizeBackendError("ERR_LOBSTERAI_CLAIM_COMPLETED_WITH_STREAK|3")
      ).toBe("每日签到已完成（已连续 3 天）");

      setGlobalLocale("en", false);
      expect(
        localizeBackendError(
          "ERR_LOBSTERAI_CLAIM_WITH_DAY|ERR_LOBSTERAI_CLAIM_SUCCESS|5ERR_LOBSTERAI_CLAIM_DAY|3/30"
        )
      ).toBe("Daily check-in succeeded: +5 credits (day 3/30)");
    });

    it("localizes codearts claim summary with confirm note", () => {
      setGlobalLocale("zh-CN", false);
      expect(
        localizeBackendError(
          "ERR_CODEARTS_CLAIM_SUCCESS|10 ERR_QUOTA_UNIT_CREDITS ERR_CODEARTS_CLAIM_CONFIRM_NOTE|timeout"
        )
      ).toBe("码道每日签到成功，领取 10 积分 （确认阶段异常，可稍后重试：timeout）");
    });

    it("has an err.* entry in all three dictionaries", () => {
      for (const [locale, dict] of [
        ["zh-CN", zhCN],
        ["zh-TW", zhTW],
        ["en", en],
      ] as const) {
        const keys = Object.keys(dict).filter((k) => k.startsWith("err."));
        expect(keys.length, `${locale} has no err.* keys`).toBeGreaterThan(0);
      }
    });
  });

  it("storage 错误码按当前语种渲染，明细保留在句尾", () => {
    setGlobalLocale("en", false);
    expect(localizeBackendError("ERR_STORAGE_SQLITE|database is locked")).toBe(
      "Database operation failed: database is locked"
    );
    expect(localizeBackendError("ERR_STORAGE_NOT_FOUND|pool-1")).toBe(
      "Record not found: pool-1"
    );

    setGlobalLocale("zh-CN", false);
    expect(localizeBackendError("ERR_STORAGE_SQLITE|database is locked")).toBe(
      "数据库操作失败：database is locked"
    );
  });

  it("Agent 重启提示错误码按当前语种渲染", () => {
    setGlobalLocale("en", false);
    expect(localizeBackendError("ERR_MINIMAX_CODE_RESTART_REQUIRED")).toBe(
      "Config updated — restart MiniMax Code to apply"
    );
    expect(localizeBackendError("ERR_CODEX_RESTART_REQUIRED")).toContain("app-server");

    setGlobalLocale("zh-CN", false);
    expect(localizeBackendError("ERR_MINIMAX_CODE_RESTART_REQUIRED")).toBe(
      "配置已更新，重启 MiniMax Code 后生效"
    );
  });
});
