// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { PluginItemDto } from "../../types/plugin";
import { PluginAddDialog } from "./PluginAddDialog";

afterEach(cleanup);

const plugin: PluginItemDto = {
  id: "codex_sub",
  name: "Codex Sub",
  version: "1.0.0",
  order: 1,
  kind: "egress",
  transport: "subprocess",
  source: "external",
  enabled: true,
  added: false,
  overridesBuiltin: false,
  shortTagline: "Codex 订阅",
  brand: { shortTagline: "Codex 订阅" },
  reasoningEfforts: [],
  wireProtocols: ["openai_chat"],
  permissions: [],
};

function renderDialog(open: boolean) {
  return render(
    <PluginAddDialog
      open={open}
      plugins={[plugin]}
      busy={false}
      installing={false}
      onClose={vi.fn()}
      onAdd={vi.fn()}
      onImportFile={vi.fn()}
      onImportFolder={vi.fn()}
      onRequestPurge={vi.fn()}
    />
  );
}

describe("PluginAddDialog", () => {
  it("清空搜索与勾选即使由父组件直接关闭", () => {
    const { rerender } = renderDialog(true);
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "codex" } });
    fireEvent.click(screen.getByRole("checkbox"));
    expect((screen.getByRole("checkbox") as HTMLInputElement).checked).toBe(true);

    // 父组件在「清理残留数据」时直接置 open=false，不经过 close()。
    rerender(
      <PluginAddDialog
        open={false}
        plugins={[plugin]}
        busy={false}
        installing={false}
        onClose={vi.fn()}
        onAdd={vi.fn()}
        onImportFile={vi.fn()}
        onImportFolder={vi.fn()}
        onRequestPurge={vi.fn()}
      />
    );
    rerender(
      <PluginAddDialog
        open
        plugins={[plugin]}
        busy={false}
        installing={false}
        onClose={vi.fn()}
        onAdd={vi.fn()}
        onImportFile={vi.fn()}
        onImportFolder={vi.fn()}
        onRequestPurge={vi.fn()}
      />
    );

    expect((screen.getByRole("textbox") as HTMLInputElement).value).toBe("");
    expect((screen.getByRole("checkbox") as HTMLInputElement).checked).toBe(false);
  });

  it("全部视图下按出口与入口自动分组，切换分类筛选可保留已勾选状态", () => {
    const egressPlugin: PluginItemDto = {
      ...plugin,
      id: "qoder_cn",
      name: "Qoder CN",
      kind: "egress",
    };
    const ingressPlugin: PluginItemDto = {
      ...plugin,
      id: "zcode",
      name: "ZCode",
      kind: "ingress",
    };
    const hybridPlugin: PluginItemDto = {
      ...plugin,
      id: "hybrid_tool",
      name: "Hybrid Tool",
      kind: "hybrid",
    };

    render(
      <PluginAddDialog
        open
        plugins={[egressPlugin, ingressPlugin, hybridPlugin]}
        busy={false}
        installing={false}
        onClose={vi.fn()}
        onAdd={vi.fn()}
        onImportFile={vi.fn()}
        onImportFolder={vi.fn()}
        onRequestPurge={vi.fn()}
      />
    );

    expect(screen.getByText("出口插件")).toBeTruthy();
    expect(screen.getByText("入口插件")).toBeTruthy();
    expect(screen.getByText("混合插件")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: /出口 · 上游通道/ }));
    expect(screen.getByText("Qoder CN")).toBeTruthy();
    expect(screen.getByText("Hybrid Tool")).toBeTruthy();
    expect(screen.queryByText("ZCode")).toBeNull();

    const egressCheckboxes = screen.getAllByRole("checkbox");
    fireEvent.click(egressCheckboxes[0]);
    expect(screen.getByRole("button", { name: "添加选中（1）" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: /入口 · Agent 接入/ }));
    expect(screen.getByText("ZCode")).toBeTruthy();
    expect(screen.getByText("Hybrid Tool")).toBeTruthy();
    expect(screen.queryByText("Qoder CN")).toBeNull();

    const ingressCheckboxes = screen.getAllByRole("checkbox");
    fireEvent.click(ingressCheckboxes[0]);
    expect(screen.getByRole("button", { name: "添加选中（2）" })).toBeTruthy();
  });
});
