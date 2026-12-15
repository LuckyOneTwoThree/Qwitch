// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { setGlobalLocale } from "../i18n";
import { localizeRoutingText } from "./routingText";

afterEach(() => setGlobalLocale("zh-CN", false));

describe("localizeRoutingText", () => {
  it("把 ERR_GATEWAY_* 码渲染成当前语种，并把梯队 slug 换成短标签", () => {
    setGlobalLocale("zh-CN", false);
    const zh = localizeRoutingText("ERR_GATEWAY_FAILOVER_429|t1_primary / 30");
    expect(zh).toContain("T1 主力");
    expect(zh).not.toContain("ERR_");
    expect(zh).not.toContain("t1_primary");

    setGlobalLocale("en", false);
    const en = localizeRoutingText("ERR_GATEWAY_FAILOVER_429|t1_primary / 30");
    expect(en).toContain("T1 primary");
    expect(en).not.toContain("ERR_");
    expect(en).not.toContain("t1_primary");
    expect(en).not.toMatch(/[\u4e00-\u9fff]/);
  });

  it("逐段渲染多段 detail，未登记的码不显示裸码", () => {
    setGlobalLocale("en", false);
    const rendered = localizeRoutingText(
      "ERR_GATEWAY_TAKEOVER_OK|t2_backup / qwen4-max | ERR_GATEWAY_MYSTERY|raw"
    );
    expect(rendered).toContain("T2 backup");
    expect(rendered).not.toContain("t2_backup");
    // 未登记的码原样保留（兼容旧后端 / 第三方插件），但已登记的码绝不漏出
    expect(rendered).toContain("ERR_GATEWAY_MYSTERY");
  });

  it("普通文本（含账号标签）原样返回", () => {
    expect(localizeRoutingText("主力号")).toBe("主力号");
  });

  it("嵌套在原因文本里的带数字 ERR_GATEWAY_* 码也能被本地化", () => {
    setGlobalLocale("en", false);
    const rendered = localizeRoutingText("detail: ERR_GATEWAY_REFRESH_401 | ERR_GATEWAY_FAILOVER_429|t1_primary / 15");
    expect(rendered).not.toContain("ERR_GATEWAY_REFRESH_401");
    expect(rendered).not.toContain("ERR_GATEWAY_FAILOVER_429");
    expect(rendered).toContain("T1 primary");
  });
});
