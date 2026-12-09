// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { formatMessage, type MessageDictionary } from "../../i18n";
import { zhCN } from "../../i18n/locales/zh-CN";
import { zhTW } from "../../i18n/locales/zh-TW";
import { en } from "../../i18n/locales/en";

/**
 * 用量 KPI 卡片的文案契约。
 *
 * 真实缺陷（真机放大截图时发现）：延迟卡片副行渲染成
 *   「平均首字 · 吐字 — · 慢请求 7.2s」
 * 「平均首字」后面根本没有数值——早期重构把模板里的数值位丢了，
 * 标签和数值分了家，读起来像指标坏了。
 *
 * 这里锁住两条不变量：
 * 1) 每个占位符都必须被填满，界面上不能残留 {xxx}；
 * 2) 每个数值都必须带着它的标签，且不能出现悬空的分隔符
 *    （「平均首字 ·」这种只有标签没有值的形态）。
 */

const DICTIONARIES: Array<[string, MessageDictionary]> = [
  ["zh-CN", zhCN],
  ["zh-TW", zhTW],
  ["en", en],
];

describe("用量 KPI 文案契约", () => {
  it.each(DICTIONARIES)("%s 的延迟卡片副行必须带上有值的吞吐", (_name, dict) => {
    const out = formatMessage(dict["usage.kpiLatencySub"], { tps: "42 tok/s" });
    expect(out).toContain("42 tok/s");
    expect(out).not.toMatch(/\{[a-zA-Z0-9_]+\}/);
    expect(out).not.toMatch(/·\s*·/);
    expect(out).not.toMatch(/·\s*$/);
  });

  it.each(DICTIONARIES)("%s 的 P95 首字必须显示具体数值", (_name, dict) => {
    const out = formatMessage(dict["usage.kpiP95Label"], { slow: "7.2s" });
    expect(out).toContain("7.2s");
    expect(out).not.toMatch(/\{[a-zA-Z0-9_]+\}/);
  });

  it.each(DICTIONARIES)("%s 的稳定性副行必须同时给出成功/切换/失败", (_name, dict) => {
    const out = formatMessage(dict["usage.kpiStabilitySub"], {
      succ: "1,040",
      failover: "4",
      failed: "5",
    });
    expect(out).toContain("1,040");
    expect(out).toContain("4");
    expect(out).toContain("5");
    expect(out).not.toMatch(/\{[a-zA-Z0-9_]+\}/);
  });

  it("zh-CN 的延迟卡片标题必须说明大字代表首字延迟", () => {
    // 大字是「平均首字延迟」，标题若写「响应速度」会与数值语义脱节
    expect(zhCN["usage.kpiLatency"]).toContain("首字");
    expect(zhTW["usage.kpiLatency"]).toContain("首字");
    expect(en["usage.kpiLatency"].toLowerCase()).toContain("first token");
  });
});
