import { describe, expect, it } from "vitest";
import { stabilizeByKey } from "./stableRefs";

interface Row {
  id: string;
  value: number;
}

const keyOf = (row: Row) => row.id;

describe("stabilizeByKey", () => {
  it("returns the previous array when content is deep-equal", () => {
    const prev: Row[] = [
      { id: "a", value: 1 },
      { id: "b", value: 2 },
    ];
    const next: Row[] = [
      { id: "a", value: 1 },
      { id: "b", value: 2 },
    ];
    expect(stabilizeByKey(prev, next, keyOf)).toBe(prev);
  });

  it("reuses unchanged item references and replaces changed ones", () => {
    const prev: Row[] = [
      { id: "a", value: 1 },
      { id: "b", value: 2 },
    ];
    const next: Row[] = [
      { id: "a", value: 1 },
      { id: "b", value: 3 },
    ];
    const result = stabilizeByKey(prev, next, keyOf);
    expect(result).not.toBe(prev);
    expect(result[0]).toBe(prev[0]);
    expect(result[1]).toBe(next[1]);
  });

  it("returns a new array when order changes even if items are unchanged", () => {
    const prev: Row[] = [
      { id: "a", value: 1 },
      { id: "b", value: 2 },
    ];
    const next: Row[] = [
      { id: "b", value: 2 },
      { id: "a", value: 1 },
    ];
    const result = stabilizeByKey(prev, next, keyOf);
    expect(result).not.toBe(prev);
    expect(result[0]).toBe(prev[1]);
    expect(result[1]).toBe(prev[0]);
  });

  it("handles additions and removals", () => {
    const prev: Row[] = [{ id: "a", value: 1 }];
    const added = stabilizeByKey(prev, [{ id: "a", value: 1 }, { id: "b", value: 2 }], keyOf);
    expect(added).toHaveLength(2);
    expect(added[0]).toBe(prev[0]);
    const removed = stabilizeByKey(added, [{ id: "a", value: 1 }], keyOf);
    expect(removed).toHaveLength(1);
    expect(removed[0]).toBe(prev[0]);
  });
});
