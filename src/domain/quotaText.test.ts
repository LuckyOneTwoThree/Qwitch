import { describe, expect, it } from "vitest";
import { localizedQuotaText } from "./quotaText";

const t = (key: string, vars?: Record<string, string | number>) =>
  `${key}|${JSON.stringify(vars ?? {})}`;

describe("localizedQuotaText", () => {
  it("prefers structured key and params", () => {
    expect(
      localizedQuotaText(
        {
          quotaText: "剩余 10 积分",
          quotaTextKey: "pool.quota.remaining",
          quotaTextParams: { remaining: "10", unit: "credits" },
        },
        t
      )
    ).toContain('"remaining":"10"');
  });

  it("parses legacy remaining and used formats", () => {
    expect(localizedQuotaText({ quotaText: "剩余 10 积分" }, t)).toContain(
      "pool.quota.remaining"
    );
    expect(localizedQuotaText({ quotaText: "10 / 20 次" }, t)).toContain(
      "pool.quota.used"
    );
    expect(localizedQuotaText({ quotaText: "API 密钥" }, t)).toContain(
      "pool.quota.apiKey"
    );
    expect(localizedQuotaText({ quotaText: "尚未刷新额度" }, t)).toContain(
      "pool.quota.notRefreshed"
    );
  });

  it("keeps unknown text unchanged", () => {
    expect(localizedQuotaText({ quotaText: "custom" }, t)).toBe("custom");
  });
});
