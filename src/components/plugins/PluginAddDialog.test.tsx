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
});
