// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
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
      expect(screen.getAllByText("Codex 订阅").length).toBeGreaterThan(0);
    });
  });

  it("安装含未知字段的插件时以 warning 提示告警", async () => {
    const onToast = vi.fn();
    h.invoke.mockImplementation(async (cmd: string) => {
      if (cmd === "list_plugins_cmd") return [plugin];
      if (cmd === "pick_file") return "/tmp/warn.zip";
      if (cmd === "install_external_plugin_cmd") {
        return {
          ...plugin,
          warnings: ["ERR_PLUGIN_UNKNOWN_FIELD|codex_sub: wireProtocol"],
        };
      }
      return null;
    });
    render(<PluginCenterCard isTauriRuntime onToast={onToast} />);

    await waitFor(() => {
      expect(screen.getAllByText("Codex 订阅").length).toBeGreaterThan(0);
    });
    fireEvent.click(screen.getByRole("button", { name: "添加插件" }));
    fireEvent.click(await screen.findByRole("button", { name: "导入 .zip / .json" }));

    await waitFor(() => {
      expect(onToast).toHaveBeenCalledWith(
        expect.stringContaining("wireProtocol"),
        "warning"
      );
    });
  });

  it("卸载外部插件时可选择同时删除账号数据", async () => {
    h.invoke.mockImplementation(async (cmd: string) => {
      if (cmd === "list_plugins_cmd") return [plugin];
      if (cmd === "remove_external_plugin_cmd") return [];
      return null;
    });
    render(<PluginCenterCard isTauriRuntime onToast={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getAllByText("Codex 订阅").length).toBeGreaterThan(0);
    });
    fireEvent.click(screen.getByRole("button", { name: "卸载外部插件" }));
    await screen.findByText("卸载插件？");
    fireEvent.click(await screen.findByLabelText(/同时删除该插件的账号数据/));
    fireEvent.click(screen.getByRole("button", { name: "卸载" }));

    await waitFor(() => {
      expect(h.invoke).toHaveBeenCalledWith("remove_external_plugin_cmd", {
        pluginId: "codex_sub",
        purgeAccounts: true,
      });
    });
  });
});
