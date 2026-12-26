// @vitest-environment jsdom
import { renderHook, act, cleanup } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AppSettings } from "../types/qwitch";

const h = vi.hoisted(() => ({
  invoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: h.invoke }));

import { useSettingsStore } from "./useSettingsStore";
import { setGlobalLocale } from "../i18n";

beforeEach(() => {
  h.invoke.mockReset();
  window.localStorage.clear();
});

afterEach(() => {
  cleanup();
  setGlobalLocale("zh-CN", false);
  vi.clearAllMocks();
});

describe("useSettingsStore", () => {
  it("取消插件信任弹窗时不污染前端状态，后续设置保存仍可正常提交", async () => {
    const showToast = vi.fn();
    const pendingAutoClaimRef = { current: false };

    const { result } = renderHook(() =>
      useSettingsStore({
        isTauriRuntime: true,
        showToast,
        pendingAutoClaimRef,
      })
    );

    h.invoke.mockImplementation(async (cmd: string, args?: { settings?: AppSettings }) => {
      if (cmd === "request_plugin_trust") {
        throw new Error("已取消：未授予该插件的信任");
      }
      if (cmd === "save_app_settings") {
        return args?.settings;
      }
      return null;
    });

    let ok = true;
    await act(async () => {
      ok = await result.current.saveAppSettings({
        trustedAdapters: ["ext_demo"],
        trustedAdapterHashes: { ext_demo: "hash_1" },
      });
    });

    expect(ok).toBe(false);
    expect(result.current.appSettings.trustedAdapters).toEqual([]);
    expect(result.current.appSettingsRef.current.trustedAdapters).toEqual([]);
    // 首载未完成时先回读磁盘设置作为合并基线，再申请信任票据。
    expect(h.invoke).toHaveBeenNthCalledWith(1, "get_app_settings");
    expect(h.invoke).toHaveBeenNthCalledWith(2, "request_plugin_trust", { adapterId: "ext_demo" });

    // 取消之后修改主题，不应携带未批准的插件信任也不应触发报错
    let themeOk = false;
    await act(async () => {
      themeOk = await result.current.saveAppSettings({ theme: "dark" }, true);
    });

    expect(themeOk).toBe(true);
    expect(result.current.appSettings.theme).toBe("dark");
    expect(result.current.appSettings.trustedAdapters).toEqual([]);
    expect(h.invoke).toHaveBeenLastCalledWith(
      "save_app_settings",
      expect.objectContaining({
        settings: expect.objectContaining({
          theme: "dark",
          trustedAdapters: [],
        }),
        trustedAdapterTickets: {},
      })
    );
  });

  it("已信任插件内容哈希变化时，重新申请原生确认票据并提交", async () => {
    const showToast = vi.fn();
    const pendingAutoClaimRef = { current: false };

    const { result } = renderHook(() =>
      useSettingsStore({
        isTauriRuntime: true,
        showToast,
        pendingAutoClaimRef,
      })
    );

    act(() => {
      result.current.applyIncomingSettings(
        {
          trustedAdapters: ["ext_demo"],
          trustedAdapterHashes: { ext_demo: "hash_old" },
        },
        true
      );
    });

    h.invoke.mockImplementation(async (cmd: string, args?: { settings?: AppSettings }) => {
      if (cmd === "request_plugin_trust") {
        return "ticket-resign-1";
      }
      if (cmd === "save_app_settings") {
        return args?.settings;
      }
      return null;
    });

    let ok = false;
    await act(async () => {
      ok = await result.current.saveAppSettings({
        trustedAdapters: ["ext_demo"],
        trustedAdapterHashes: { ext_demo: "hash_new" },
      });
    });

    expect(ok).toBe(true);
    expect(h.invoke).toHaveBeenNthCalledWith(1, "request_plugin_trust", {
      adapterId: "ext_demo",
    });
    expect(h.invoke).toHaveBeenNthCalledWith(
      2,
      "save_app_settings",
      expect.objectContaining({
        trustedAdapterTickets: { ext_demo: "ticket-resign-1" },
      })
    );
  });

  it("save_app_settings 后端返回失败时正确回滚前端状态与主题", async () => {
    const showToast = vi.fn();
    const pendingAutoClaimRef = { current: false };

    const { result } = renderHook(() =>
      useSettingsStore({
        isTauriRuntime: true,
        showToast,
        pendingAutoClaimRef,
      })
    );

    act(() => {
      result.current.applyIncomingSettings({ theme: "light" }, true);
    });
    expect(result.current.theme).toBe("light");

    h.invoke.mockRejectedValue(new Error("磁盘不可写"));

    let ok = true;
    await act(async () => {
      ok = await result.current.saveAppSettings({ theme: "dark" });
    });

    expect(ok).toBe(false);
    expect(result.current.appSettings.theme).toBe("light");
    expect(result.current.theme).toBe("light");
    expect(showToast).toHaveBeenCalledWith(expect.stringContaining("保存设置失败"), "error");
  });

  it("首载未完成时保存先回读磁盘设置，不会用默认值覆盖既有配置", async () => {
    const showToast = vi.fn();
    const pendingAutoClaimRef = { current: false };

    const { result } = renderHook(() =>
      useSettingsStore({
        isTauriRuntime: true,
        showToast,
        pendingAutoClaimRef,
      })
    );

    h.invoke.mockImplementation(async (cmd: string, args?: { settings?: AppSettings }) => {
      if (cmd === "get_app_settings") {
        return {
          theme: "light",
          trustedAdapters: ["ext_keep"],
          trustedAdapterHashes: { ext_keep: "hash_keep" },
          customClientPaths: { trae_cn: "/Applications/Trae.app" },
        };
      }
      if (cmd === "save_app_settings") {
        return args?.settings;
      }
      return null;
    });

    let ok = false;
    await act(async () => {
      ok = await result.current.saveAppSettings({ theme: "dark" }, true);
    });

    expect(ok).toBe(true);
    expect(h.invoke).toHaveBeenNthCalledWith(1, "get_app_settings");
    // 未显式修改的字段必须来自磁盘快照，而不是模块默认值。
    expect(h.invoke).toHaveBeenLastCalledWith(
      "save_app_settings",
      expect.objectContaining({
        settings: expect.objectContaining({
          theme: "dark",
          trustedAdapters: ["ext_keep"],
          trustedAdapterHashes: { ext_keep: "hash_keep" },
          customClientPaths: { trae_cn: "/Applications/Trae.app" },
        }),
      })
    );
  });

  it("自定义客户端路径变更时先申请原生信任票据，再随保存提交", async () => {
    const showToast = vi.fn();
    const pendingAutoClaimRef = { current: false };

    const { result } = renderHook(() =>
      useSettingsStore({
        isTauriRuntime: true,
        showToast,
        pendingAutoClaimRef,
      })
    );

    act(() => {
      result.current.applyIncomingSettings({ customClientPaths: {} }, true);
    });

    const customPath = "D:\\Apps\\WorkBuddy\\WorkBuddy.exe";
    h.invoke.mockImplementation(async (cmd: string, args?: { settings?: AppSettings }) => {
      if (cmd === "request_client_path_trust") {
        return "ticket-path-1";
      }
      if (cmd === "save_app_settings") {
        return args?.settings;
      }
      return null;
    });

    let ok = false;
    await act(async () => {
      ok = await result.current.saveAppSettings({
        customClientPaths: { workbuddy: customPath },
      });
    });

    expect(ok).toBe(true);
    expect(h.invoke).toHaveBeenNthCalledWith(1, "request_client_path_trust", {
      toolId: "workbuddy",
      path: customPath,
    });
    expect(h.invoke).toHaveBeenNthCalledWith(
      2,
      "save_app_settings",
      expect.objectContaining({
        trustedClientPathTickets: { workbuddy: "ticket-path-1" },
      })
    );
  });

  it("白名单内的客户端路径返回空票据时不提交信任项", async () => {
    const showToast = vi.fn();
    const pendingAutoClaimRef = { current: false };

    const { result } = renderHook(() =>
      useSettingsStore({
        isTauriRuntime: true,
        showToast,
        pendingAutoClaimRef,
      })
    );

    act(() => {
      result.current.applyIncomingSettings({ customClientPaths: {} }, true);
    });

    const customPath = "C:\\Program Files\\WorkBuddy\\WorkBuddy.exe";
    h.invoke.mockImplementation(async (cmd: string, args?: { settings?: AppSettings }) => {
      if (cmd === "request_client_path_trust") {
        return "";
      }
      if (cmd === "save_app_settings") {
        return args?.settings;
      }
      return null;
    });

    let ok = false;
    await act(async () => {
      ok = await result.current.saveAppSettings({
        customClientPaths: { workbuddy: customPath },
      });
    });

    expect(ok).toBe(true);
    expect(h.invoke).toHaveBeenNthCalledWith(1, "request_client_path_trust", {
      toolId: "workbuddy",
      path: customPath,
    });
    expect(h.invoke).toHaveBeenNthCalledWith(
      2,
      "save_app_settings",
      expect.objectContaining({ trustedClientPathTickets: {} })
    );
  });

  it("取消客户端路径信任弹窗时不保存且前端状态未被脏化", async () => {
    const showToast = vi.fn();
    const pendingAutoClaimRef = { current: false };

    const { result } = renderHook(() =>
      useSettingsStore({
        isTauriRuntime: true,
        showToast,
        pendingAutoClaimRef,
      })
    );

    act(() => {
      result.current.applyIncomingSettings({ customClientPaths: {} }, true);
    });

    const customPath = "D:\\Apps\\WorkBuddy\\WorkBuddy.exe";
    h.invoke.mockImplementation(async (cmd: string) => {
      if (cmd === "request_client_path_trust") {
        throw new Error("已取消：未信任该客户端路径");
      }
      return null;
    });

    let ok = true;
    await act(async () => {
      ok = await result.current.saveAppSettings({
        customClientPaths: { workbuddy: customPath },
      });
    });

    expect(ok).toBe(false);
    expect(result.current.appSettings.customClientPaths).toEqual({});
    expect(result.current.appSettingsRef.current.customClientPaths).toEqual({});
    expect(h.invoke).not.toHaveBeenCalledWith("save_app_settings", expect.anything());
    expect(showToast).toHaveBeenCalledWith(
      expect.stringContaining("未获得信任确认"),
      "warning"
    );
  });

  it("显式保存未改文本的自定义路径时仍会触发重签校验，防止指纹变更后死锁", async () => {
    const showToast = vi.fn();
    const pendingAutoClaimRef = { current: false };

    const { result } = renderHook(() =>
      useSettingsStore({
        isTauriRuntime: true,
        showToast,
        pendingAutoClaimRef,
      })
    );

    const customPath = "D:\\Apps\\WorkBuddy\\WorkBuddy.exe";
    act(() => {
      result.current.applyIncomingSettings({ customClientPaths: { workbuddy: customPath } }, true);
    });

    h.invoke.mockImplementation(async (cmd: string, args?: { settings?: AppSettings }) => {
      if (cmd === "request_client_path_trust") {
        return "ticket-resign-1";
      }
      if (cmd === "save_app_settings") {
        return args?.settings;
      }
      return null;
    });

    let ok = false;
    await act(async () => {
      ok = await result.current.saveAppSettings({
        customClientPaths: { workbuddy: customPath },
      });
    });

    expect(ok).toBe(true);
    expect(h.invoke).toHaveBeenNthCalledWith(1, "request_client_path_trust", {
      toolId: "workbuddy",
      path: customPath,
    });
    expect(h.invoke).toHaveBeenNthCalledWith(
      2,
      "save_app_settings",
      expect.objectContaining({
        trustedClientPathTickets: { workbuddy: "ticket-resign-1" },
      })
    );
  });

  it("首载未完成时保存先回读磁盘设置，但不得覆盖用户已编辑的草稿", async () => {
    const showToast = vi.fn();
    const pendingAutoClaimRef = { current: false };

    const { result } = renderHook(() =>
      useSettingsStore({
        isTauriRuntime: true,
        showToast,
        pendingAutoClaimRef,
      })
    );

    act(() => {
      result.current.setJitterRangeMs([2000, 4000]);
      result.current.setLogRetention({ archiveAfterDays: 30, maxActiveCount: 500 });
    });

    h.invoke.mockImplementation(async (cmd: string, args?: { settings?: AppSettings }) => {
      if (cmd === "get_app_settings") {
        return {
          theme: "light",
          jitterMinMs: 1000,
          jitterMaxMs: 2000,
          logArchiveAfterDays: 7,
          logMaxActiveCount: 100,
        };
      }
      if (cmd === "save_app_settings") {
        return args?.settings;
      }
      return null;
    });

    let ok = false;
    await act(async () => {
      ok = await result.current.saveAppSettings({ theme: "dark" }, true);
    });

    expect(ok).toBe(true);
    expect(result.current.jitterRangeMs).toEqual([2000, 4000]);
    expect(result.current.logRetention).toEqual({
      archiveAfterDays: 30,
      maxActiveCount: 500,
    });
  });

  it("后台同步设置时不覆盖 localStorage 中的语言偏好", () => {
    const showToast = vi.fn();
    const pendingAutoClaimRef = { current: false };
    window.localStorage.setItem("qwitch.locale", "en");

    const { result } = renderHook(() =>
      useSettingsStore({
        isTauriRuntime: true,
        showToast,
        pendingAutoClaimRef,
      })
    );

    act(() => {
      result.current.applyIncomingSettings({ locale: "zh-CN" }, true);
    });

    expect(window.localStorage.getItem("qwitch.locale")).toBe("en");
  });
});
