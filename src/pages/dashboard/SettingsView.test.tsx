// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MOCK_ADAPTERS } from "../../data/mockStore";
import { normalizeAppSettings } from "../../context/settingsUtils";
import type { AppSettings, ExternalAdapterInfo } from "../../types/qwitch";

const saveAppSettings = vi.fn();
const refreshClientStatuses = vi.fn();
const showToast = vi.fn();
let settings: AppSettings;
let tauri = false;

vi.mock("../../context/QwitchContext", () => ({
  useQwitch: () => ({
    adapters: MOCK_ADAPTERS,
    appSettings: settings,
    clientStatuses: {},
    isTauriRuntime: tauri,
    jitterRangeMs: [1500, 3500],
    setJitterRangeMs: vi.fn(),
    logRetention: { archiveAfterDays: 14, maxActiveCount: 200 },
    setLogRetention: vi.fn(),
    refreshClientStatuses,
    saveAppSettings,
  }),
  useFeedback: () => ({ showToast }),
  useToastActions: () => ({ showToast }),
}));
vi.mock("../../components/UpdateCard", () => ({ UpdateCard: () => null }));

import { SettingsView, type SettingsViewProps } from "./SettingsView";

function renderView(over: Partial<SettingsViewProps> = {}) {
  const props: SettingsViewProps = {
    autoStartDescription: "desc",
    externalPlugins: [],
    trustedDraft: [],
    setTrustedDraft: vi.fn(),
    pathDrafts: {},
    setPathDrafts: vi.fn(),
    setPathDraftsDirty: vi.fn(),
    reloadExternalPlugins: vi.fn().mockResolvedValue(undefined),
    setConfirmLogAction: vi.fn(),
    ...over,
  };
  render(<SettingsView {...props} />);
  return props;
}

/**
 * 切换标签页现在走「先退后进」的动效编排：旧面板淡出后才换内容，
 * 因此断言前必须等待新面板真正挂载。
 */
async function openTab(name: RegExp, expectedText: string) {
  fireEvent.click(screen.getByRole("tab", { name }));
  await waitFor(() => {
    expect(screen.getByText(expectedText)).toBeTruthy();
  });
}

beforeEach(() => {
  settings = normalizeAppSettings();
  tauri = false;
  saveAppSettings.mockReset().mockResolvedValue(true);
  refreshClientStatuses.mockReset().mockResolvedValue(undefined);
  showToast.mockReset();
});
afterEach(cleanup);

describe("SettingsView", () => {
  it("marks the active theme with aria-checked and saves a new one", () => {
    settings = { ...settings, theme: "light" };
    renderView();
    // 主题选择是单选组：语义为 radiogroup/radio + aria-checked，
    // 而不是若干个独立的 aria-pressed 开关按钮。
    expect(screen.getByRole("radio", { name: "浅色" }).getAttribute("aria-checked")).toBe("true");
    expect(screen.getByRole("radio", { name: "深色" }).getAttribute("aria-checked")).toBe("false");
    fireEvent.click(screen.getByRole("radio", { name: "深色" }));
    expect(saveAppSettings).toHaveBeenCalledWith({ theme: "dark" }, true);
  });

  it("saves the theme exactly once per click", () => {
    // 分段控件的点击会同时「移动焦点」和「切换选中」。若两者都触发 onChange，
    // 一次点击就会写盘两次——对设置项来说意味着重复的持久化调用。
    renderView();
    saveAppSettings.mockClear();
    fireEvent.click(screen.getByRole("radio", { name: "深色" }));
    expect(saveAppSettings).toHaveBeenCalledTimes(1);
  });

  it("toggles close-to-tray (default on) off", () => {
    renderView();
    const sw = screen.getByRole("switch", { name: /关闭主窗口时隐藏/ });
    expect(sw.getAttribute("aria-checked")).toBe("true");
    fireEvent.click(sw);
    expect(saveAppSettings).toHaveBeenCalledWith({ closeToTray: false });
  });

  it("switches cleanly between the 5 settings category tabs", async () => {
    renderView();
    expect(screen.getByText("桌面常驻与启动偏好")).toBeTruthy();
    await openTab(/自动化与日志/, "自动化巡检与每日签到策略");
    await openTab(/客户端环境/, "本机客户端环境探测与路径覆盖");
    // 插件中心默认停在「插件列表」分栏：已注册适配器不再是独立区块
    // （它的条目就是插件列表里的出口插件，单列一遍等于同一工具出现两次）。
    await openTab(/插件中心/, "双端插件中心（出口订阅 + 入口 Agent）");
    await openTab(/关于与更新/, "关于 Qwitch");
  });

  it("moves focus with arrow keys and keeps a single tab stop", async () => {
    renderView();
    const tablist = screen.getByRole("tablist");
    const general = screen.getByRole("tab", { name: /常规与外观/ });
    expect(general.getAttribute("tabindex")).toBe("0");
    expect(
      screen.getByRole("tab", { name: /自动化与日志/ }).getAttribute("tabindex")
    ).toBe("-1");

    fireEvent.keyDown(tablist, { key: "ArrowRight" });
    await waitFor(() => {
      expect(
        screen.getByRole("tab", { name: /自动化与日志/ }).getAttribute("tabindex")
      ).toBe("0");
    });
    expect(document.activeElement?.textContent).toContain("自动化与日志");
  });

  it("requires confirmation before enabling auto daily claim", async () => {
    const props = renderView();
    await openTab(/自动化与日志/, "自动化巡检与每日签到策略");
    fireEvent.click(screen.getByRole("switch", { name: /发现待领福利时自动后台签到/ }));
    expect(saveAppSettings).not.toHaveBeenCalled();
    expect(props.setConfirmLogAction).toHaveBeenCalledTimes(1);
    const action = (props.setConfirmLogAction as ReturnType<typeof vi.fn>).mock.calls[0][0];
    expect(action.danger).toBe(true);
    return action.run().then(() => {
      expect(saveAppSettings).toHaveBeenCalledWith({ autoClaimDaily: true });
    });
  });

  it("disables auto daily claim immediately without confirmation", async () => {
    settings = { ...settings, autoClaimDaily: true };
    const props = renderView();
    await openTab(/自动化与日志/, "自动化巡检与每日签到策略");
    fireEvent.click(screen.getByRole("switch", { name: /发现待领福利时自动后台签到/ }));
    expect(props.setConfirmLogAction).not.toHaveBeenCalled();
    expect(saveAppSettings).toHaveBeenCalledWith({ autoClaimDaily: false });
  });

  it("isolates the unattended auto-claim switch into the danger zone", async () => {
    renderView();
    await openTab(/自动化与日志/, "自动化巡检与每日签到策略");
    expect(screen.getByText("危险操作")).toBeTruthy();
    // 危险行带 .settings-row-danger 标记（左侧玫红竖线），与普通设置行区分开
    const dangerRow = screen
      .getByRole("switch", { name: /发现待领福利时自动后台签到/ })
      .closest(".settings-row");
    expect(dangerRow?.className).toContain("settings-row-danger");
  });

  it("shows a persistent 已保存 badge after a section is saved", async () => {
    renderView();
    await openTab(/自动化与日志/, "自动化巡检与每日签到策略");
    expect(screen.queryByText("已保存")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /保存配置/ }));
    await waitFor(() => {
      expect(screen.getByText("已保存")).toBeTruthy();
    });
    expect(saveAppSettings).toHaveBeenCalled();
  });

  it("marks path drafts dirty on input and saves them then re-probes clients", async () => {
    const trae = MOCK_ADAPTERS.find((a) => a.capabilities.supportsClientSwitch)!;
    const props = renderView({ pathDrafts: { [trae.id]: "/old" } });
    await openTab(/客户端环境/, "本机客户端环境探测与路径覆盖");
    const input = screen.getByLabelText(`${trae.name} 自定义客户端路径`) as HTMLInputElement;
    expect(input.value).toBe("/old");
    fireEvent.change(input, { target: { value: "/new" } });
    expect(props.setPathDraftsDirty).toHaveBeenCalledWith(true);

    fireEvent.click(screen.getByRole("button", { name: /保存路径覆盖/ }));
    await waitFor(() => expect(refreshClientStatuses).toHaveBeenCalled());
    expect(saveAppSettings).toHaveBeenCalledWith({ customClientPaths: { [trae.id]: "/old" } });
    expect(props.setPathDraftsDirty).toHaveBeenLastCalledWith(false);
  });

  it("keeps drafts dirty when saving paths fails", async () => {
    saveAppSettings.mockResolvedValue(false);
    const props = renderView({ pathDrafts: { a: "/x" } });
    await openTab(/客户端环境/, "本机客户端环境探测与路径覆盖");
    fireEvent.click(screen.getByRole("button", { name: /保存路径覆盖/ }));
    await waitFor(() => expect(saveAppSettings).toHaveBeenCalled());
    expect(props.setPathDraftsDirty).not.toHaveBeenCalled();
    expect(refreshClientStatuses).not.toHaveBeenCalled();
  });

  it("lists trusted custom install paths and lets the user remove trust", async () => {
    const trae = MOCK_ADAPTERS.find((a) => a.capabilities.supportsClientSwitch)!;
    const trustedPath = "D:\\Apps\\Trae\\Trae.exe";
    // 模拟 Windows canonicalize 输出的 `\\?\` 扩展长度前缀：内部存储保留，展示时剥离
    const canonicalPath = `\\\\?\\${trustedPath}`;
    settings = {
      ...settings,
      customClientPaths: { [trae.id]: trustedPath },
      trustedClientPaths: { [trae.id]: canonicalPath },
    };
    const props = renderView({ pathDrafts: { [trae.id]: trustedPath } });
    await openTab(/客户端环境/, "本机客户端环境探测与路径覆盖");
    expect(screen.getByText("已信任的自定义安装路径")).toBeTruthy();
    expect(screen.getByText(trustedPath)).toBeTruthy();
    expect(screen.queryByText(canonicalPath)).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: `移除 ${trae.name} 的已信任路径` }));
    await waitFor(() =>
      expect(saveAppSettings).toHaveBeenCalledWith({ customClientPaths: {} })
    );
    expect(props.setPathDrafts).toHaveBeenCalledWith({});
    expect(props.setPathDraftsDirty).toHaveBeenCalledWith(false);
    expect(refreshClientStatuses).toHaveBeenCalled();
  });

  it("pins content hashes when saving plugin trust and blocks reserved plugins", async () => {
    tauri = true;
    const plugins: ExternalAdapterInfo[] = [
      { id: "ext_ok", name: "Ext OK", version: "1.0.0", platforms: [], trusted: true, reserved: false, contentHash: "h1", hashMismatch: false },
      { id: "trae_cn", name: "Reserved", version: "1.0.0", platforms: [], trusted: false, reserved: true, contentHash: "h2", hashMismatch: false },
    ];
    const props = renderView({ externalPlugins: plugins, trustedDraft: ["ext_ok"] });
    await openTab(/插件中心/, "双端插件中心（出口订阅 + 入口 Agent）");
    // 外部信任是插件中心的第二个分栏：同屏只展示一个面板
    fireEvent.click(screen.getByRole("radio", { name: /外部信任/ }));
    await waitFor(() => expect(screen.getByText("外部插件信任管理")).toBeTruthy());
    expect((screen.getByRole("switch", { name: /插件 Reserved/ }) as HTMLButtonElement).disabled).toBe(true);
    expect(screen.getByRole("switch", { name: /停用插件 Ext OK/ }).getAttribute("aria-checked")).toBe("true");

    fireEvent.click(screen.getByRole("button", { name: /保存信任设置/ }));
    await waitFor(() => expect(props.reloadExternalPlugins).toHaveBeenCalled());
    expect(saveAppSettings).toHaveBeenCalledWith(
      { trustedAdapters: ["ext_ok"], trustedAdapterHashes: { ext_ok: "h1" } },
      true
    );
    expect(showToast).toHaveBeenCalledWith("插件信任设置已保存，重启 Qwitch 后生效", "success");
  });

  it("shows launchAtLoginWarning only when launchAtLogin is enabled", () => {
    settings = {
      ...settings,
      launchAtLogin: true,
      launchAtLoginWarning: "macOS 系统设置已禁用 Qwitch 的登录项",
    };
    renderView();
    expect(screen.getByText("macOS 系统设置已禁用 Qwitch 的登录项")).toBeTruthy();

    cleanup();
    settings = {
      ...settings,
      launchAtLogin: false,
      launchAtLoginWarning: "macOS 系统设置已禁用 Qwitch 的登录项",
    };
    renderView();
    expect(screen.queryByText("macOS 系统设置已禁用 Qwitch 的登录项")).toBeNull();
  });
});
