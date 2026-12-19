// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

const showToastMock = vi.fn();
vi.mock("../../context/QwitchContext", () => ({
  useFeedback: () => ({ showToast: showToastMock }),
  useToastActions: () => ({ showToast: showToastMock }),
}));

import { ExportBackupModal } from "./ExportBackupModal";

/**
 * 导出备份弹窗的测试。
 *
 * 本轮修掉的最关键缺陷：**生成的加密口令拿不到**。
 * 此前口令只被写进两个 type=password 字段，没有查看或复制入口，
 * 用户换机时无法解密自己刚导出的备份。
 * 这里的用例把这个行为锁死，防止将来被改回去。
 */

beforeEach(() => {
  invokeMock.mockReset();
  showToastMock.mockReset();
  Object.assign(navigator, {
    clipboard: { writeText: vi.fn().mockResolvedValue(undefined) },
  });
});

afterEach(cleanup);

function renderModal() {
  const onClose = vi.fn();
  const onSuccess = vi.fn();
  render(
    <ExportBackupModal open onClose={onClose} onSuccess={onSuccess} />
  );
  return { onClose, onSuccess };
}

function passphraseInput(): HTMLInputElement {
  return document.getElementById("backup-passphrase") as HTMLInputElement;
}

describe("ExportBackupModal 口令可见性与复制", () => {
  it("默认掩码显示口令", () => {
    renderModal();
    expect(passphraseInput().type).toBe("password");
  });

  it("点击「显示口令」后明文呈现", () => {
    renderModal();
    fireEvent.change(passphraseInput(), { target: { value: "Abcdef123!" } });
    fireEvent.click(screen.getByRole("button", { name: "显示口令" }));
    expect(passphraseInput().type).toBe("text");
    expect(passphraseInput().value).toBe("Abcdef123!");
  });

  it("复制按钮把当前口令写入剪贴板", async () => {
    renderModal();
    fireEvent.change(passphraseInput(), { target: { value: "Abcdef123!" } });
    fireEvent.click(screen.getByRole("button", { name: "复制" }));
    expect(navigator.clipboard.writeText).toHaveBeenCalledWith("Abcdef123!");
  });

  it("生成强口令后自动明文展示，两次输入一致", () => {
    renderModal();
    fireEvent.click(screen.getByRole("button", { name: /生成高强度口令/ }));
    const pass = passphraseInput();
    const confirm = document.getElementById("backup-passphrase-confirm") as HTMLInputElement;
    expect(pass.type).toBe("text");
    expect(pass.value.length).toBeGreaterThanOrEqual(20);
    expect(confirm.value).toBe(pass.value);
  });

  it("口令不足 8 位时导出按钮不可用", () => {
    renderModal();
    fireEvent.change(passphraseInput(), { target: { value: "short" } });
    const confirm = document.getElementById("backup-passphrase-confirm") as HTMLInputElement;
    fireEvent.change(confirm, { target: { value: "short" } });
    const submit = screen.getByRole("button", { name: "选择保存位置并导出" });
    expect((submit as HTMLButtonElement).disabled).toBe(true);
  });

  it("两次输入不一致时导出按钮不可用", () => {
    renderModal();
    fireEvent.change(passphraseInput(), { target: { value: "Abcdef123!" } });
    const confirm = document.getElementById("backup-passphrase-confirm") as HTMLInputElement;
    fireEvent.change(confirm, { target: { value: "Different1!" } });
    const submit = screen.getByRole("button", { name: "选择保存位置并导出" });
    expect((submit as HTMLButtonElement).disabled).toBe(true);
  });

  it("两次输入一致且足够长时导出按钮可用", () => {
    renderModal();
    fireEvent.change(passphraseInput(), { target: { value: "Abcdef123!" } });
    const confirm = document.getElementById("backup-passphrase-confirm") as HTMLInputElement;
    fireEvent.change(confirm, { target: { value: "Abcdef123!" } });
    const submit = screen.getByRole("button", { name: "选择保存位置并导出" });
    expect((submit as HTMLButtonElement).disabled).toBe(false);
  });

  it("导出成功后清空口令，避免留在内存/视图里", async () => {
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "pick_backup_save_path") return Promise.resolve("/tmp/backup.qwitch-backup");
      if (cmd === "export_encrypted_backup")
        return Promise.resolve({ filePath: "/tmp/backup.qwitch-backup", accountsCount: 2, poolsCount: 1 });
      return Promise.resolve(null);
    });
    renderModal();
    fireEvent.change(passphraseInput(), { target: { value: "Abcdef123!" } });
    const confirm = document.getElementById("backup-passphrase-confirm") as HTMLInputElement;
    fireEvent.change(confirm, { target: { value: "Abcdef123!" } });
    fireEvent.click(screen.getByRole("button", { name: "选择保存位置并导出" }));

    await vi.waitFor(() => {
      expect(passphraseInput().value).toBe("");
    });
  });
});
