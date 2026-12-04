import { describe, expect, it } from "vitest";
import { batchOutcome } from "./batchOutcome";

describe("batchOutcome", () => {
  it("后端下发的 outcome 优先，不再解析文案", () => {
    expect(batchOutcome("批量任务已完成", "failure")).toBe("failure");
    expect(batchOutcome("成功 3 个，跳过 1 个，异常 2 个", "success")).toBe("success");
    expect(batchOutcome("", "all-skipped")).toBe("all-skipped");
  });

  it("查额摘要含异常必须判失败（回归：refresh 曾被短路成成功）", () => {
    expect(batchOutcome("额度刷新完成：成功 3 个，跳过 1 个，异常 2 个")).toBe("failure");
    expect(batchOutcome("额度刷新完成：成功 0 个，跳过 0 个，异常 5 个")).toBe("failure");
  });

  it("领取摘要含异常 / 失败 / 失敗 / failed 都判失败", () => {
    expect(batchOutcome("串行领取完成：成功 1 个，跳过 2 个，异常 1 个")).toBe("failure");
    expect(batchOutcome("冷切领取完成：成功 1 个，跳过 2 个（2 个账号冷切失败）")).toBe(
      "failure"
    );
    expect(batchOutcome("Claim finished: succeeded 2, failed 1")).toBe("failure");
  });

  it("全部跳过与正常成功区分开", () => {
    expect(batchOutcome("冷切领取完成：成功 0 个，跳过 3 个，异常 0 个")).toBe("all-skipped");
    expect(batchOutcome("冷切领取完成：成功 2 个，跳过 3 个，异常 0 个")).toBe("success");
  });

  it("无计数的兜底文案按成功处理", () => {
    expect(batchOutcome("批量任务已完成")).toBe("success");
    expect(batchOutcome("")).toBe("success");
  });

  it("异常 0 个不算失败", () => {
    expect(batchOutcome("额度刷新完成：成功 3 个，跳过 1 个，异常 0 个")).toBe("success");
  });
});
