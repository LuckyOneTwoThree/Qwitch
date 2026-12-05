import { describe, expect, it } from "vitest";
import { moveWithinEnabled, reorderIds } from "./pluginOrder";

const enabled = (ids: string[]) => new Set(ids);

describe("reorderIds", () => {
  it("把项目移动到目标位置", () => {
    expect(reorderIds(["a", "b", "c"], 0, 2)).toEqual(["b", "c", "a"]);
    expect(reorderIds(["a", "b", "c"], 2, 0)).toEqual(["c", "a", "b"]);
  });

  it("越界或原位时返回副本", () => {
    const order = ["a", "b"];
    expect(reorderIds(order, 0, 0)).toEqual(order);
    expect(reorderIds(order, -1, 1)).toEqual(order);
    expect(reorderIds(order, 0, 5)).toEqual(order);
  });
});

describe("moveWithinEnabled", () => {
  it("在相邻已启用项之间上移", () => {
    const order = ["a", "b", "c"];
    expect(moveWithinEnabled(order, enabled(["a", "b", "c"]), "b", -1)).toEqual([
      "b",
      "a",
      "c",
    ]);
  });

  it("在相邻已启用项之间下移", () => {
    const order = ["a", "b", "c"];
    expect(moveWithinEnabled(order, enabled(["a", "b", "c"]), "b", 1)).toEqual([
      "a",
      "c",
      "b",
    ]);
  });

  it("跳过停用项，只与相邻已启用项交换", () => {
    const order = ["a", "b", "c", "d"];
    expect(moveWithinEnabled(order, enabled(["a", "c"]), "c", -1)).toEqual([
      "c",
      "b",
      "a",
      "d",
    ]);
  });

  it("已经在边界时返回原顺序副本", () => {
    const order = ["a", "b"];
    const next = moveWithinEnabled(order, enabled(["a", "b"]), "a", -1);
    expect(next).toEqual(order);
    expect(next).not.toBe(order);
  });

  it("未知插件返回原顺序", () => {
    const order = ["a", "b"];
    expect(moveWithinEnabled(order, enabled(["a", "b"]), "missing", 1)).toEqual(order);
  });
});
