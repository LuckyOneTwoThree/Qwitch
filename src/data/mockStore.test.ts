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
  "codex_sub",
  "github_copilot",
  "claude_sub",
];

const MOCK_ACCOUNT_TOOL_IDS = BUILTIN_TOOL_IDS.slice(0, 8);

describe("mockStore parity", () => {
  it("has an adapter for every built-in egress tool", () => {
    for (const id of BUILTIN_TOOL_IDS) {
      expect(MOCK_ADAPTERS.some((a) => a.id === id)).toBe(true);
    }
  });
  it("has a mock account for every core built-in tool", () => {
    for (const id of MOCK_ACCOUNT_TOOL_IDS) {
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
