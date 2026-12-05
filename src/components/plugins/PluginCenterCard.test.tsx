// @vitest-environment jsdom
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

const h = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: h.invoke }));

import type { PluginItemDto } from "../../types/plugin";
import { PluginCenterCard } from "./PluginCenterCard";

afterEach(() => {
  cleanup();
  h.invoke.mockReset();
});

const plugin: PluginItemDto = {
  id: "codex_sub",
  name: "Codex Sub",
  version: "1.0.0",
  order: 1,
  kind: "egress",
  transport: "subprocess",
  source: "external",
  enabled: true,
  added: true,
  overridesBuiltin: false,
  shortTagline: "Codex 订阅",
  brand: { shortTagline: "Codex 订阅" },
  reasoningEfforts: [],
  wireProtocols: ["openai_chat"],
  permissions: [],
};

describe("PluginCenterCard", () => {
  it("加载插件目录并渲染已安装插件", async () => {
    h.invoke.mockResolvedValue([plugin]);
    render(<PluginCenterCard isTauriRuntime onToast={vi.fn()} />);

    await waitFor(() => {
      expect(h.invoke).toHaveBeenCalledWith("list_plugins_cmd");
      expect(screen.getAllByText("Codex Sub").length).toBeGreaterThan(0);
    });
  });
});
