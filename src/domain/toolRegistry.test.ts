import { describe, expect, it } from "vitest";
import { t } from "../i18n";
import type { AdapterManifest } from "../types/qwitch";
import { getToolBrandMeta, getVisibleTools } from "./toolRegistry";

const BUILTIN_IDS = [
  "trae_cn",
  "workbuddy",
  "qoder_cn",
  "minimax_code_cn",
  "lobsterai",
  "doubaowork",
  "codearts",
];

function makeAdapter(id: string, name = id): AdapterManifest {
  return {
    id,
    name,
    version: "1.0.0",
    isBuiltin: true,
    capabilities: {
      authMethods: ["local_import"],
      supportsQuotaQuery: true,
      supportsDailyClaim: true,
      supportsClientSwitch: true,
      claimRequiresClientSwitch: false,
      supportsMultiInstance: false,
    },
  };
}

describe("toolRegistry", () => {
  it("内置工具的名称/标语来自 i18n", () => {
    expect(getToolBrandMeta("trae_cn").tagline).toBe(t("tools.traeCn.tagline"));
    expect(getToolBrandMeta("workbuddy").shortTagline).toBe(t("tools.workbuddy.short"));
  });

  it("名称优先使用适配器提供的 manifest 名称", () => {
    const meta = getToolBrandMeta("workbuddy", [makeAdapter("workbuddy", "WorkBuddy")]);
    expect(meta.name).toBe("WorkBuddy");
  });

  it("未知工具不抛错并回退到 id", () => {
    expect(getToolBrandMeta("unknown_tool").name).toBe("unknown_tool");
  });

  it("没有插件目录时可见工具保持适配器顺序", () => {
    const adapters = BUILTIN_IDS.map((id) => makeAdapter(id));
    expect(getVisibleTools(adapters).map((tool) => tool.id)).toEqual(BUILTIN_IDS);
  });
});
