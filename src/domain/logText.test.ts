// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { setGlobalLocale } from "../i18n";
import { formatLogMessage } from "./logText";
import type { ActionLogItem } from "../types/qwitch";

function makeLog(overrides: Partial<ActionLogItem> = {}): ActionLogItem {
  return {
    id: 1,
    toolId: "workbuddy",
    actionType: "claim",
    resultStatus: "skipped",
    messageSanitized: "主力号 今日已领取，幂等校验自动跳过",
    createdAt: "2026-12-07T00:00:00.000Z",
    ...overrides,
  };
}

afterEach(() => setGlobalLocale("zh-CN", false));

describe("formatLogMessage", () => {
  it("renders a structured log in the active locale", () => {
    const log = makeLog({
      messageKey: "log.msg.claim.skippedAlreadyClaimed",
      messageParams: JSON.stringify({ label: "主力号" }),
    });

    setGlobalLocale("en", false);
    expect(formatLogMessage(log, "en")).toBe(
      "主力号 was already claimed today; the idempotent check skipped it"
    );

    setGlobalLocale("zh-CN", false);
    expect(formatLogMessage(log, "zh-CN")).toBe("主力号 今日已领取，幂等校验自动跳过");
  });

  it("falls back to the stored text for legacy rows without a key", () => {
    const log = makeLog();
    expect(formatLogMessage(log, "en")).toBe("主力号 今日已领取，幂等校验自动跳过");
  });

  it("falls back when the key is not registered or params are broken", () => {
    const unknownKey = makeLog({ messageKey: "log.msg.notRegistered" });
    expect(formatLogMessage(unknownKey, "en")).toBe(unknownKey.messageSanitized);

    // 参数串坏掉时按无参数渲染；模板有占位符则保留占位符，但绝不抛异常
    const broken = makeLog({
      messageKey: "log.msg.claim.skippedAlreadyClaimed",
      messageParams: "{not json",
    });
    expect(() => formatLogMessage(broken, "en")).not.toThrow();
  });

  it("renders query and keepalive messages with multiple params", () => {
    const query = makeLog({
      actionType: "query",
      resultStatus: "success",
      messageKey: "log.msg.query.refreshed",
      messageParams: JSON.stringify({ label: "主力号", uid: "a1b2" }),
    });
    expect(formatLogMessage(query, "en")).toBe(
      "Refreshed the latest quota for 主力号 (a1b2)"
    );

    const keepalive = makeLog({
      actionType: "keepalive",
      resultStatus: "success",
      messageKey: "log.msg.keepalive.renewed",
      messageParams: JSON.stringify({ label: "主力号" }),
    });
    expect(formatLogMessage(keepalive, "zh-TW")).toContain("背景已自動續期");
  });
});
