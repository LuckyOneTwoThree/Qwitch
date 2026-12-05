import { describe, expect, it } from "vitest";
import type { PluginKind } from "../types/plugin";
import {
  getEgressPluginOrder,
  getIngressPluginOrder,
  getPluginById,
  setPluginCatalog,
  type PluginCatalogEntry,
} from "./pluginCatalog";

function entry(
  id: string,
  kind: PluginKind,
  order: number,
  extra: Partial<PluginCatalogEntry> = {}
): PluginCatalogEntry {
  return {
    id,
    name: id,
    kind,
    source: "builtin",
    enabled: true,
    order,
    brand: { shortTagline: "" },
    ...extra,
  };
}

describe("pluginCatalog", () => {
  it("出口与入口使用各自独立的排序", () => {
    setPluginCatalog([
      entry("e1", "egress", 0, { egressOrder: 0 }),
      entry("e2", "egress", 1, { egressOrder: 1 }),
      entry("i1", "ingress", 2, { ingressOrder: 0 }),
      entry("i2", "ingress", 3, { ingressOrder: 1 }),
      entry("hybrid", "hybrid", 4, { egressOrder: 2, ingressOrder: 2 }),
    ]);

    expect(getEgressPluginOrder()).toEqual(["e1", "e2", "hybrid"]);
    expect(getIngressPluginOrder()).toEqual(["i1", "i2", "hybrid"]);
  });

  it("保留 enabled 状态供其他视图过滤", () => {
    setPluginCatalog([
      entry("on", "egress", 0, { enabled: true }),
      entry("off", "egress", 1, { enabled: false }),
    ]);

    expect(getPluginById("on")?.enabled).toBe(true);
    expect(getPluginById("off")?.enabled).toBe(false);
  });

  it("保留 added 状态供“可添加”区区分", () => {
    setPluginCatalog([
      entry("added", "egress", 0, { added: true }),
      entry("available", "egress", 1, { added: false }),
    ]);

    expect(getPluginById("added")?.added).toBe(true);
    expect(getPluginById("available")?.added).toBe(false);
  });

  it("历史别名归一后可查到规范插件", () => {
    setPluginCatalog([entry("trae_cn", "egress", 0), entry("qoder_cn", "egress", 1)]);

    expect(getPluginById("trae")?.id).toBe("trae_cn");
    expect(getPluginById("qoder")?.id).toBe("qoder_cn");
    expect(getPluginById("unknown")).toBeUndefined();
  });
});
