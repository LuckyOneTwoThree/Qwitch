// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

const testApiProvider = vi.hoisted(() => vi.fn());

vi.mock("../../context/QwitchContext", () => ({
  useQwitch: () => ({
    apiProviders: [],
    saveApiProvider: vi.fn(),
    addApiProviderKey: vi.fn(),
    testApiProvider,
  }),
  useToastActions: () => ({ showToast: vi.fn() }),
}));

import { ApiProviderModal } from "./ApiProviderModal";

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe("ApiProviderModal", () => {
  it("本地化连接测试失败的后端 ERR 码", async () => {
    testApiProvider.mockResolvedValue({
      ok: false,
      latencyMs: 0,
      discoveredModels: [],
      modelCount: 0,
      error: "ERR_API_PROVIDER_KEY_REQUIRED_FOR_NEW_URL",
    });

    render(<ApiProviderModal open onClose={vi.fn()} />);
    fireEvent.click(screen.getByRole("button", { name: "测试连接" }));

    await waitFor(() => {
      expect(screen.getByText(/已修改 Base URL 且未填写 Key/)).toBeTruthy();
    });
    expect(document.body.textContent).not.toContain("ERR_API_PROVIDER_KEY_REQUIRED_FOR_NEW_URL");
  });
});
