import { describe, expect, it } from "vitest";
import {
  formatModelSpec,
  formatModelSpecTitle,
  formatTokenCount,
  hasDistinctContextTiers,
  splitModelTierId,
} from "./modelMeta";

describe("模型规格格式化", () => {
  it("按百万/千分档展示，区分 1024 与十进制标称，且不编造数字", () => {
    expect(formatTokenCount(1_048_576)).toBe("1M");
    expect(formatTokenCount(2_097_152)).toBe("2M");
    expect(formatTokenCount(131_072)).toBe("128K");
    expect(formatTokenCount(256_000)).toBe("256K");
    expect(formatTokenCount(200_000)).toBe("200K");
    expect(formatTokenCount(128_000)).toBe("128K");
    expect(formatTokenCount(undefined)).toBeNull();
    expect(formatTokenCount(0)).toBeNull();
  });

  it("有输出上限时一并展示，并防止输出>上下文倒挂", () => {
    expect(formatModelSpec({ contextWindow: 1_048_576, maxOutputTokens: 131_072 })).toBe(
      "1M 上下文 · 输出 128K"
    );
    expect(formatModelSpec({ contextWindow: 1_000_000 })).toBe("1M 上下文");
    expect(formatModelSpec({ contextWindow: 256_000, maxOutputTokens: 384_000 })).toBe(
      "256K 上下文"
    );
    expect(formatModelSpec({})).toBeNull();
  });

  it("多档位上下文展示为合并档位与清晰提示", () => {
    const opt = {
      contextWindow: 256_000,
      contextSource: "live",
      contextWindowTiers: [
        { key: "dev", label: "标准", tokens: 256_000 },
        { key: "max", label: "MAX", tokens: 1_000_000 },
      ],
    };
    expect(formatModelSpec(opt)).toBe("256K / 1M 上下文");
    expect(formatModelSpecTitle(opt)).toBe(
      "分档上下文：标准 256K / MAX 1M（当前网关默认走 256K 档）"
    );
    expect(
      formatModelSpecTitle({ contextWindow: 1_000_000, contextSource: "meta" })
    ).toContain("models.dev 理论上限");
    const singleEn = formatModelSpecTitle(
      { contextWindow: 1_000_000, maxOutputTokens: 131_072, contextSource: "meta" },
      "en"
    );
    expect(singleEn).toContain("context");
    expect(singleEn).toContain("models.dev");
    expect(singleEn).not.toMatch(/[\u4e00-\u9fff]/);

    // 档位标签按 key 查词典：英文界面不得漏出后端历史行里的中文 label
    const en = formatModelSpecTitle(opt, "en");
    expect(en).toContain("Standard 256K");
    expect(en).toContain("MAX 1M");
    expect(en).not.toMatch(/[\u4e00-\u9fff]/);
    // 未登记的档位 key 回落后端 label
    expect(
      formatModelSpecTitle({
        contextWindow: 256_000,
        contextWindowTiers: [
          { key: "ultra", label: "ULTRA", tokens: 256_000 },
          { key: "max", label: "MAX", tokens: 1_000_000 },
        ],
      })
    ).toContain("分档上下文：ULTRA 256K / MAX 1M");
  });

  it("能正确拆分 @max 档位后缀并识别真伪多档位", () => {
    expect(splitModelTierId("qwen4-max@max")).toEqual({
      baseId: "qwen4-max",
      tierKey: "max",
    });
    expect(splitModelTierId("qwen4-max")).toEqual({
      baseId: "qwen4-max",
      tierKey: null,
    });
    expect(splitModelTierId("claude-3-5-sonnet-v2@20241022")).toEqual({
      baseId: "claude-3-5-sonnet-v2@20241022",
      tierKey: null,
    });
    expect(
      hasDistinctContextTiers({
        contextWindowTiers: [
          { key: "dev", label: "标准", tokens: 200_000 },
          { key: "max", label: "MAX", tokens: 200_000 },
        ],
      })
    ).toBe(false);
    expect(
      hasDistinctContextTiers({
        contextWindowTiers: [
          { key: "dev", label: "标准", tokens: 200_000 },
          { key: "max", label: "MAX", tokens: 1_000_000 },
        ],
      })
    ).toBe(true);
  });
});
