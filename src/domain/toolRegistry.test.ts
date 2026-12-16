import { afterEach, describe, expect, it } from "vitest";
import { t } from "../i18n";
import type { AdapterManifest } from "../types/qwitch";
import { setPluginCatalog } from "./pluginCatalog";
import {
  formatModelIdForDisplay,
  getExposedVendorName,
  getExposedVendorNameVersion,
  getToolBrandMeta,
  getVisibleTools,
  syncApiProviderBrandRegistry,
  syncExposedVendorNames,
} from "./toolRegistry";

const BUILTIN_IDS = [
  "trae_cn",
  "workbuddy",
  "workbuddy_ai",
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
  afterEach(() => {
    syncApiProviderBrandRegistry([]);
    syncExposedVendorNames(null);
  });
  it("内置工具的名称/标语来自 i18n", () => {
    expect(getToolBrandMeta("trae_cn").tagline).toBe(t("tools.traeCn.tagline"));
    expect(getToolBrandMeta("workbuddy").shortTagline).toBe(t("tools.workbuddy.short"));
  });

  it("内置厂商的名称以 i18n 词典为准，词典没有这个名字时才回落到 manifest", () => {
    expect(getToolBrandMeta("workbuddy", [makeAdapter("workbuddy", "Manifest 名")]).name).toBe(
      t("tools.workbuddy.name")
    );
    expect(getToolBrandMeta("demo_builtin", [makeAdapter("demo_builtin", "演示内置")]).name).toBe(
      "演示内置"
    );
  });

  it("外部插件的名称来自 manifest", () => {
    const external = { ...makeAdapter("external_demo", "外部插件"), isBuiltin: false };
    expect(getToolBrandMeta("external_demo", [external]).name).toBe("外部插件");
  });

  it("未知工具不抛错并回退到 id", () => {
    expect(getToolBrandMeta("unknown_tool").name).toBe("unknown_tool");
  });

  it("没有插件目录时可见工具保持适配器顺序", () => {
    const adapters = BUILTIN_IDS.map((id) => makeAdapter(id));
    expect(getVisibleTools(adapters).map((tool) => tool.id)).toEqual(BUILTIN_IDS);
  });

  it("停用插件仍保留在订阅资产列表里，但标记为未启用", () => {
    setPluginCatalog([
      {
        id: "trae_cn",
        name: "Trae CN",
        kind: "egress",
        source: "builtin",
        enabled: true,
        order: 0,
        brand: { shortTagline: "" },
      },
      {
        id: "workbuddy",
        name: "WorkBuddy",
        kind: "egress",
        source: "builtin",
        enabled: false,
        order: 1,
        brand: { shortTagline: "" },
      },
    ]);
    try {
      const adapters = [makeAdapter("trae_cn")];
      const tools = getVisibleTools(adapters);
      expect(tools.map((tool) => tool.id)).toEqual(["trae_cn", "workbuddy"]);
      expect(tools.find((tool) => tool.id === "workbuddy")?.enabled).toBe(false);
    } finally {
      setPluginCatalog([]);
    }
  });

  it("未添加插件不出现在可见工具里", () => {
    setPluginCatalog([
      {
        id: "trae_cn",
        name: "Trae CN",
        kind: "egress",
        source: "builtin",
        added: true,
        enabled: true,
        order: 0,
        brand: { shortTagline: "" },
      },
      {
        id: "workbuddy",
        name: "WorkBuddy",
        kind: "egress",
        source: "builtin",
        added: false,
        enabled: false,
        order: 1,
        brand: { shortTagline: "" },
      },
    ]);
    try {
      const adapters = [makeAdapter("trae_cn")];
      expect(getVisibleTools(adapters).map((tool) => tool.id)).toEqual(["trae_cn"]);
    } finally {
      setPluginCatalog([]);
    }
  });

  it("没有账号适配器的外部出口插件不进入订阅资产列表", () => {
    setPluginCatalog([
      {
        id: "trae_cn",
        name: "Trae CN",
        kind: "egress",
        source: "builtin",
        added: true,
        enabled: true,
        order: 0,
        brand: { shortTagline: "" },
      },
      {
        id: "declarative_router",
        name: "Declarative Router",
        kind: "egress",
        source: "external",
        added: true,
        enabled: true,
        order: 1,
        brand: { shortTagline: "" },
      },
    ]);
    try {
      const adapters = [makeAdapter("trae_cn")];
      expect(getVisibleTools(adapters).map((tool) => tool.id)).toEqual(["trae_cn"]);
    } finally {
      setPluginCatalog([]);
    }
  });

  it("自定义 API 厂商同步到品牌注册表后优先展示配置名称", () => {
    syncApiProviderBrandRegistry([
      {
        id: "api_custom",
        name: "我的中转",
        baseUrl: "https://relay.example.com",
      },
    ]);
    const meta = getToolBrandMeta("api_custom");
    expect(meta.name).toBe("我的中转");
    expect(meta.shortTagline).toBe("API · 我的中转");
    expect(meta.tagline).toBe("https://relay.example.com");

    syncApiProviderBrandRegistry([
      {
        id: "api_custom",
        name: "MyRelay Pro",
        baseUrl: "https://relay.example.com",
      },
    ]);
    expect(getToolBrandMeta("api_custom").name).toBe("MyRelay Pro");

    syncApiProviderBrandRegistry([]);
    expect(getToolBrandMeta("api_custom").name).toBe("api_custom");
  });

  it("模型 id 展示时用厂商名替换 API 厂哈希前缀", () => {
    syncApiProviderBrandRegistry([
      {
        id: "api_custom_b7bcbcfc",
        name: "书生",
        baseUrl: "https://relay.example.com",
      },
    ]);
    try {
      expect(formatModelIdForDisplay("api_custom_b7bcbcfc/sage-s2.1-flash")).toBe(
        "书生/sage-s2.1-flash",
      );
      // 内置厂商与裸模型 id 保持原样，避免影响已有可读标识
      expect(formatModelIdForDisplay("workbuddy/deepseek-v4-pro")).toBe(
        "workbuddy/deepseek-v4-pro",
      );
      expect(formatModelIdForDisplay("sage-s2.1-flash")).toBe("sage-s2.1-flash");
    } finally {
      syncApiProviderBrandRegistry([]);
    }
  });

  it("暴露模型厂商名以后端映射为准，缺失时回退品牌元数据", () => {
    // 内置厂商的 i18n 名可以与后端不同（如 Codex 订阅 / Codex），暴露模型必须跟后端。
    syncExposedVendorNames({ codex_sub: "Codex", api_custom_x: "后端名" });
    expect(getExposedVendorName("codex_sub")).toBe("Codex");
    expect(getExposedVendorName("api_custom_x")).toBe("后端名");
    // 映射里没有的 tool id 仍走品牌元数据（浏览器预览 / 旧快照）。
    expect(getExposedVendorName("workbuddy")).toBe(getToolBrandMeta("workbuddy").name);

    syncExposedVendorNames({ api_custom_x: "后端名" });
    expect(formatModelIdForDisplay("api_custom_x/gpt-5")).toBe("后端名/gpt-5");
  });

  it("后端映射内容不变时不递增版本号，变化时才递增", () => {
    syncExposedVendorNames({ codex_sub: "Codex" });
    const before = getExposedVendorNameVersion();

    syncExposedVendorNames({ codex_sub: "Codex" });
    expect(getExposedVendorNameVersion()).toBe(before);

    // 条目相同（顺序无关）不递增；空白名字的条目被忽略，不会挤掉回退路径。
    syncExposedVendorNames({ codex_sub: "Codex", workbuddy: "  " });
    expect(getExposedVendorNameVersion()).toBe(before);
    expect(getExposedVendorName("workbuddy")).toBe(getToolBrandMeta("workbuddy").name);

    syncExposedVendorNames({ codex_sub: "Codex 订阅" });
    expect(getExposedVendorNameVersion()).toBe(before + 1);

    syncExposedVendorNames(null);
    expect(getExposedVendorNameVersion()).toBe(before + 2);
    expect(getExposedVendorName("codex_sub")).toBe(getToolBrandMeta("codex_sub").name);
  });
});
