import { describe, expect, it } from "vitest";
import { INITIAL_ACCOUNTS, MOCK_ADAPTERS } from "./mockStore";

const BUILTIN_TOOL_IDS = [
  "trae_cn",
  "workbuddy",
  "workbuddy_ai",
  "qoder_cn",
  "minimax_code_cn",
  "lobsterai",
  "doubaowork",
  "codearts",
];

describe("mockStore parity", () => {
  it("has an adapter and an account for every built-in tool", () => {
    for (const id of BUILTIN_TOOL_IDS) {
      expect(MOCK_ADAPTERS.some((a) => a.id === id)).toBe(true);
      expect(INITIAL_ACCOUNTS.some((a) => a.toolId === id)).toBe(true);
    }
  });
  it("minimax_code_cn supports daily claim", () => {
    expect(MOCK_ADAPTERS.find((a) => a.id === "minimax_code_cn")?.capabilities.supportsDailyClaim).toBe(true);
  });
  it("lobsterai supports daily claim and client switch", () => {
    const lobster = MOCK_ADAPTERS.find((a) => a.id === "lobsterai");
    expect(lobster?.capabilities.supportsDailyClaim).toBe(true);
    expect(lobster?.capabilities.supportsClientSwitch).toBe(true);
  });
  it("doubaowork supports daily claim and client switch", () => {
    const dw = MOCK_ADAPTERS.find((a) => a.id === "doubaowork");
    expect(dw?.capabilities.supportsDailyClaim).toBe(true);
    expect(dw?.capabilities.supportsClientSwitch).toBe(true);
  });
});
