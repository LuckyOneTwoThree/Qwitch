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

  it("renders failed rows by error code for non-Chinese locales", () => {
    const failed = makeLog({
      resultStatus: "failed",
      errorCode: "RISK_TRIGGERED",
      messageKey: "log.msg.operationFailed",
      messageParams: JSON.stringify({ label: "主力号" }),
      messageSanitized: "主力号 操作中止：触发上游风控",
    });

    // 英文：动作 + 按码摘要，不含中文原文
    const en = formatLogMessage(failed, "en");
    expect(en).toContain("主力号: operation aborted");
    expect(en).toContain("Blocked by upstream risk control");
    expect(en).not.toContain("触发上游风控");

    // 中文：保留后端原文（信息最全）
    expect(formatLogMessage(failed, "zh-CN")).toBe("主力号 操作中止：触发上游风控");
    expect(formatLogMessage(failed, "zh-TW")).toBe("主力号 操作中止：触发上游风控");

    // 缺 label 时回落原文，绝不输出半截摘要
    const noLabel = makeLog({
      resultStatus: "failed",
      errorCode: "AUTH_EXPIRED",
      messageKey: "log.msg.operationFailed",
      messageSanitized: "操作中止：登录态失效",
    });
    expect(formatLogMessage(noLabel, "en")).toBe("操作中止：登录态失效");
  });

  it("renders claim rows by reward kind with a localized unit slug", () => {
    const granted = makeLog({
      resultStatus: "success",
      messageKey: "log.msg.claim.rewardGranted",
      messageParams: JSON.stringify({
        label: "主力号",
        uid: "u***1",
        amount: "5",
        unit: "days",
      }),
    });

    setGlobalLocale("en", false);
    expect(formatLogMessage(granted, "en")).toBe("主力号 (u***1) claimed successfully: 5 days");

    setGlobalLocale("zh-CN", false);
    expect(formatLogMessage(granted, "zh-CN")).toBe("主力号 (u***1) 领取成功：5 天");
  });

  it("falls back to the raw claim text when the unit slug is not registered", () => {
    const log = makeLog({
      resultStatus: "success",
      messageKey: "log.msg.claim.rewardGranted",
      messageParams: JSON.stringify({
        label: "主力号",
        uid: "u***1",
        amount: "10",
        unit: "mystery_unit",
      }),
    });

    // 未登记 slug：{unit} 缺翻译，整行回落原文（后端 raw/summary），绝不输出裸键
    setGlobalLocale("en", false);
    expect(formatLogMessage(log, "en")).toBe("主力号 今日已领取，幂等校验自动跳过");
  });

  it("localizes encoded failure messages in Chinese locales", () => {
    const failed = makeLog({
      resultStatus: "failed",
      errorCode: "INTERNAL_ERROR",
      messageKey: "log.msg.operationFailed",
      messageParams: JSON.stringify({ label: "主力号" }),
      messageSanitized: "ERR_ACCOUNT_QUERY_FAILED|主力号 / boom",
    });

    const zh = formatLogMessage(failed, "zh-CN");
    expect(zh).toContain("查询失败");
    expect(zh).not.toContain("ERR_ACCOUNT_QUERY_FAILED");

    const tw = formatLogMessage(failed, "zh-TW");
    expect(tw).toContain("查詢失敗");
    expect(tw).not.toContain("ERR_ACCOUNT_QUERY_FAILED");
  });

  it("localizes an embedded ERR code in keyless claim rows", () => {
    const log = makeLog({
      resultStatus: "success",
      messageSanitized:
        "LobsterAI (lob_1***) ERR_LOBSTERAI_CLAIM_WITH_DAY|ERR_LOBSTERAI_CLAIM_SUCCESS|5ERR_LOBSTERAI_CLAIM_DAY|3/30",
    });

    setGlobalLocale("zh-CN", false);
    expect(formatLogMessage(log, "zh-CN")).toBe(
      "LobsterAI (lob_1***) 每日签到成功 +5 积分（第 3/30 天）"
    );

    setGlobalLocale("en", false);
    expect(formatLogMessage(log, "en")).toBe(
      "LobsterAI (lob_1***) Daily check-in succeeded: +5 credits (day 3/30)"
    );
  });

  it("localizes embedded ERR codes in operationFailed rows for Chinese locales", () => {
    const failed = makeLog({
      resultStatus: "failed",
      errorCode: "INTERNAL_ERROR",
      messageKey: "log.msg.operationFailed",
      messageParams: JSON.stringify({ label: "主力号" }),
      messageSanitized: "主力号 操作中止：ERR_ACCOUNT_QUERY_FAILED|主力号 / boom",
    });

    const zh = formatLogMessage(failed, "zh-CN");
    expect(zh).not.toContain("ERR_ACCOUNT_QUERY_FAILED");
    expect(zh).toContain("查询失败");

    const noLabel = makeLog({
      resultStatus: "failed",
      errorCode: "INTERNAL_ERROR",
      messageKey: "log.msg.operationFailed",
      messageSanitized: "操作中止：ERR_ACCOUNT_QUERY_FAILED|主力号 / boom",
    });
    expect(formatLogMessage(noLabel, "en")).not.toContain("ERR_ACCOUNT_QUERY_FAILED");
  });

});
