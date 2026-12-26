// @vitest-environment jsdom
import { renderHook, act, cleanup } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  AccountSummary,
  AdapterManifest,
  AppSettings,
  BatchProgressState,
  SwitchDialogState,
} from "../types/qwitch";

/**
 * `useAccountStore` 是全仓库最大的模块（1300+ 行），此前**零测试**。
 * 这里覆盖的是「无需真实 Tauri 运行时即可验证」的关键编排逻辑：
 * 批量任务互斥、切号弹窗状态机、导入前置校验、事件监听注册/注销。
 *
 * 真实 IPC 路径（invoke 到 Rust）由后端 Rust 测试与集成冒烟覆盖，
 * 此处通过 mock 掉 `@tauri-apps/api` 聚焦前端状态机本身。
 */

const h = vi.hoisted(() => ({
  invoke: vi.fn(),
  listen: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: h.invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: h.listen }));

import { useAccountStore } from "./useAccountStore";

const DEFAULT_SETTINGS: AppSettings = {
  jitterMinMs: 1500,
  jitterMaxMs: 3500,
  theme: "system",
  customClientPaths: {},
  logArchiveAfterDays: 14,
  logMaxActiveCount: 200,
  closeToTray: true,
  launchAtLogin: false,
  startMinimized: false,
  autoRefreshOnStartup: false,
  autoRefreshIntervalMinutes: 0,
  autoClaimDaily: false,
  trustedAdapters: [],
  trustedAdapterHashes: {},
} as AppSettings;

const EMPTY_SWITCH_DIALOG: SwitchDialogState = {
  account: null,
  phase: "confirm",
  isClientRunning: false,
};

interface Harness {
  isTauriRuntime?: boolean;
  isTrayWindow?: boolean;
}

function makeDeps(opts: Harness = {}) {
  const showToast = vi.fn();
  const setBatchProgress = vi.fn();
  const setSwitchDialog = vi.fn();
  const appendLog = vi.fn();
  const refreshLogs = vi.fn(async () => {});
  const commitSnapshot = vi.fn();
  const resetPagination = vi.fn();
  const applyIncomingSettings = vi.fn();

  const deps = {
    isTauriRuntime: opts.isTauriRuntime ?? true,
    isTrayWindow: opts.isTrayWindow ?? false,
    showToast,
    checkAppUpdate: vi.fn(async () => null),
    appendLog,
    refreshLogs,
    requestSnapshot: () => ({ seq: 1, scope: "active" as const, limit: 100 }),
    commitSnapshot,
    logScope: "active" as const,
    resetPagination,
    jitterRangeMs: [1500, 3500] as [number, number],
    appSettings: DEFAULT_SETTINGS,
    appSettingsRef: { current: DEFAULT_SETTINGS },
    applyIncomingSettings,
    batchProgress: null as BatchProgressState | null,
    setBatchProgress,
    switchDialog: EMPTY_SWITCH_DIALOG,
    setSwitchDialog,
    pendingAutoClaimRef: { current: false },
  };

  return {
    deps,
    spies: {
      showToast,
      setBatchProgress,
      setSwitchDialog,
      appendLog,
      refreshLogs,
      commitSnapshot,
      resetPagination,
      applyIncomingSettings,
    },
  };
}

beforeEach(() => {
  h.invoke.mockReset();
  h.listen.mockReset();
  // 默认：监听注册返回可注销函数
  h.listen.mockResolvedValue(() => {});
});

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe("useAccountStore", () => {
  it("Tauri 运行时下初始为空账号池，不注入 mock 数据", () => {
    const { deps } = makeDeps({ isTauriRuntime: true });
    h.invoke.mockResolvedValue([]);

    const { result } = renderHook(() => useAccountStore(deps));

    expect(result.current.accounts).toEqual([]);
    expect(result.current.adapters).toEqual([]);
  });

  it("非 Tauri 运行时（浏览器预览）注入 mock 账号池", () => {
    const { deps } = makeDeps({ isTauriRuntime: false });

    const { result } = renderHook(() => useAccountStore(deps));

    // Mock 模式下应有示例账号，便于 `npm run dev` 预览
    expect(result.current.accounts.length).toBeGreaterThan(0);
  });

  it("无候选账号时批量领取直接提示，不发起 IPC", async () => {
    const { deps, spies } = makeDeps();
    h.invoke.mockResolvedValue([]);

    const { result } = renderHook(() => useAccountStore(deps));

    await act(async () => {
      await result.current.claimDailyBatch([]);
    });

    expect(spies.showToast).toHaveBeenCalled();
    expect(h.invoke).not.toHaveBeenCalledWith("claim_daily_batch", expect.anything());
  });

  it("缺本机快照的冷切账号：批量领取给出补快照引导，不发 IPC", async () => {
    const { deps, spies } = makeDeps();
    h.invoke.mockImplementation(async (cmd: string) => {
      if (cmd === "list_accounts") {
        return [
          {
            id: "acc-snap",
            toolId: "doubaowork",
            label: "豆包-乙",
            uidMasked: "u_2***",
            status: "active",
            isActiveOnClient: false,
            hasApiToken: true,
            hasLocalSnapshot: false,
            latestQuota: {
              claimStatus: "available",
              fetchedAt: new Date().toISOString(),
              buckets: [],
            },
            updatedAt: new Date().toISOString(),
          },
        ];
      }
      if (cmd === "list_adapters") {
        return [
          {
            id: "doubaowork",
            name: "豆包工作",
            version: "1",
            isBuiltin: true,
            capabilities: {
              authMethods: ["local_import"],
              supportsQuotaQuery: true,
              supportsDailyClaim: true,
              supportsClientSwitch: true,
              claimRequiresClientSwitch: true,
              supportsMultiInstance: false,
            },
          },
        ];
      }
      if (cmd === "get_action_logs") return [];
      if (cmd === "get_action_log_stats") {
        return { activeCount: 0, archivedCount: 0, failedActiveCount: 0, noiseActiveCount: 0 };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS;
      return [];
    });

    const { result } = renderHook(() => useAccountStore(deps));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    await act(async () => {
      await result.current.claimDailyBatch(["acc-snap"]);
    });

    expect(h.invoke).not.toHaveBeenCalledWith("claim_daily_batch", expect.anything());
    expect(spies.showToast).toHaveBeenCalledWith(
      expect.stringContaining("补快照"),
      "warning"
    );
  });

  it("批量领取启动后立即进入运行态，并在 IPC 失败时回滚进度", async () => {
    const { deps, spies } = makeDeps();
    // 首次同步返回一个可领账号
    h.invoke.mockImplementation(async (cmd: string) => {
      if (cmd === "list_accounts") {
        return [
          {
            id: "acc-1",
            toolId: "trae_cn",
            label: "甲",
            uidMasked: "u_1***",
            status: "active",
            isActiveOnClient: false,
            hasApiToken: true,
            latestQuota: {
              claimStatus: "available",
              fetchedAt: new Date().toISOString(),
              buckets: [],
            },
            updatedAt: new Date().toISOString(),
          },
        ];
      }
      if (cmd === "list_adapters") {
        return [
          {
            id: "trae_cn",
            name: "Trae CN",
            version: "1",
            isBuiltin: true,
            capabilities: {
              authMethods: ["local_import"],
              supportsQuotaQuery: true,
              supportsDailyClaim: true,
              supportsClientSwitch: true,
              claimRequiresClientSwitch: true,
              supportsMultiInstance: false,
            },
          },
        ];
      }
      if (cmd === "get_action_logs") return [];
      if (cmd === "get_action_log_stats") {
        return { activeCount: 0, archivedCount: 0, failedActiveCount: 0, noiseActiveCount: 0 };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS;
      if (cmd === "claim_daily_batch") throw new Error("已有批量任务正在进行");
      return [];
    });

    const { result } = renderHook(() => useAccountStore(deps));

    // 等待首次同步完成
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    await act(async () => {
      await result.current.claimDailyBatch(["acc-1"]);
    });

    // 失败时必须清空乐观进度，否则界面会永久停留在「运行中」
    expect(spies.setBatchProgress).toHaveBeenCalledWith(null);
    expect(spies.showToast).toHaveBeenCalledWith(
      expect.stringContaining("启动领取队列失败"),
      "error"
    );
  });

  it("请求切号弹窗会写入确认态，取消后关闭", () => {
    const { deps, spies } = makeDeps();
    h.invoke.mockResolvedValue([]);

    const { result } = renderHook(() => useAccountStore(deps));

    const account = {
      id: "acc-9",
      toolId: "trae_cn",
      label: "乙",
      uidMasked: "u_9***",
      status: "active",
      isActiveOnClient: false,
      hasApiToken: true,
      updatedAt: new Date().toISOString(),
    };

    act(() => {
      result.current.requestColdSwitch(account as never);
    });
    // 实现使用 phase 状态机（confirm → closing → writing → launching → done），
    // 而非布尔 open 字段
    expect(spies.setSwitchDialog).toHaveBeenCalledWith(
      expect.objectContaining({ phase: "confirm" })
    );

    act(() => {
      result.current.cancelColdSwitch();
    });
    // 取消的实现是「清空 account 并回到 confirm 相位」，而非切到 idle
    expect(spies.setSwitchDialog).toHaveBeenCalledWith(
      expect.objectContaining({ account: null, phase: "confirm" })
    );
  });

  it("Tauri 运行时注册后端事件监听，并在卸载时全部注销", async () => {
    const { deps } = makeDeps({ isTauriRuntime: true });
    h.invoke.mockResolvedValue([]);

    const unlisteners: Array<() => void> = [];
    h.listen.mockImplementation(async () => {
      const fn = vi.fn();
      unlisteners.push(fn);
      return fn;
    });

    const { unmount } = renderHook(() => useAccountStore(deps));

    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(h.listen).toHaveBeenCalled();
    const registered = h.listen.mock.calls.map((c) => c[0]);
    expect(registered).toContain("qwitch://account-updated");
    expect(registered).toContain("qwitch://batch-progress");
    expect(registered).toContain("qwitch://logs-updated");
    expect(registered).toContain("qwitch://plugins-updated");

    unmount();

    // 卸载后每个注册的监听都必须被注销，避免事件泄漏与卸载后 setState
    expect(unlisteners.length).toBeGreaterThan(0);
    for (const fn of unlisteners) {
      expect(fn).toHaveBeenCalled();
    }
  });

  it("托盘窗口同样订阅账号/进度/设置事件（双窗口需保持一致）", async () => {
    const { deps } = makeDeps({ isTauriRuntime: true, isTrayWindow: true });
    h.invoke.mockResolvedValue([]);

    renderHook(() => useAccountStore(deps));

    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    const registered = h.listen.mock.calls.map((c) => c[0]);
    // 托盘与主窗口共享同一套事件订阅：任一侧操作后另一侧必须同步，
    // 因此 settings-updated 等事件在托盘窗口也会注册。
    expect(registered).toContain("qwitch://account-updated");
    expect(registered).toContain("qwitch://settings-updated");
    expect(registered).toContain("qwitch://plugins-updated");
  });

  it("插件集合变更事件触发跨窗口目录重拉与账号全量同步", async () => {
    const { deps } = makeDeps({ isTauriRuntime: true });
    const listeners = new Map<string, (ev: { payload: unknown }) => void>();
    h.listen.mockImplementation(
      async (event: string, cb: (ev: { payload: unknown }) => void) => {
        listeners.set(event, cb);
        return () => {};
      }
    );
    h.invoke.mockResolvedValue([]);
    // 目录加载基于 window.__TAURI_INTERNALS__ 判定运行时，测试中显式标记。
    const runtimeWindow = window as unknown as { __TAURI_INTERNALS__?: unknown };
    runtimeWindow.__TAURI_INTERNALS__ = {};

    vi.useFakeTimers();
    try {
      renderHook(() => useAccountStore(deps));
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
      });

      const onPluginsUpdated = listeners.get("qwitch://plugins-updated");
      expect(onPluginsUpdated).toBeDefined();

      h.invoke.mockClear();
      await act(async () => {
        onPluginsUpdated!({ payload: undefined });
        vi.advanceTimersByTime(150);
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });

      const cmds = h.invoke.mock.calls.map((c) => c[0]);
      // 插件目录：托盘等其它 webview 需要拿到最新集合与排序
      expect(cmds).toContain("list_plugins_cmd");
      // 适配器/账号：安装卸载后立即同步，避免残留或缺失卡片
      expect(cmds).toContain("list_adapters");
      expect(cmds).toContain("list_accounts");
    } finally {
      vi.useRealTimers();
      delete runtimeWindow.__TAURI_INTERNALS__;
    }
  });

  it("托盘窗口同样触发更新检查（否则更新条带永远不显示）", async () => {
    const { deps } = makeDeps({ isTauriRuntime: true, isTrayWindow: true });
    const checkAppUpdate = vi.fn().mockResolvedValue(null);
    h.invoke.mockResolvedValue([]);

    // 用短超时加速：托盘分支为 1500ms
    vi.useFakeTimers();
    try {
      renderHook(() =>
        useAccountStore({
          ...deps,
          checkAppUpdate,
        })
      );
      await act(async () => {
        await Promise.resolve();
      });
      await act(async () => {
        vi.advanceTimersByTime(1600);
        await Promise.resolve();
      });
      // 主窗口与托盘是两个独立 webview，updateInfo 不跨窗口共享，
      // 因此托盘必须自己发起检查，否则条带恒不显示
      expect(checkAppUpdate).toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it("增量更新新活跃账号时，自动清除同工具旧账号的本机使用中标记", async () => {
    const { deps } = makeDeps({ isTauriRuntime: true, isTrayWindow: true });
    const now = new Date().toISOString();
    const accA = {
      id: "acc-a",
      toolId: "trae_cn",
      label: "账号 A",
      uidMasked: "u_a***",
      status: "active",
      isActiveOnClient: true,
      hasApiToken: true,
      updatedAt: now,
    };
    const accB = {
      id: "acc-b",
      toolId: "trae_cn",
      label: "账号 B",
      uidMasked: "u_b***",
      status: "active",
      isActiveOnClient: false,
      hasApiToken: true,
      updatedAt: now,
    };

    const listeners = new Map<string, (ev: { payload: unknown }) => void>();
    h.listen.mockImplementation(async (event: string, cb: (ev: { payload: unknown }) => void) => {
      listeners.set(event, cb);
      return () => {};
    });

    h.invoke.mockImplementation(async (cmd: string, args?: { accountId?: string }) => {
      if (cmd === "list_adapters") return [];
      if (cmd === "list_accounts") return [accA, accB];
      if (cmd === "get_action_logs") return [];
      if (cmd === "get_action_log_stats") {
        return { activeCount: 0, archivedCount: 0, failedActiveCount: 0, noiseActiveCount: 0 };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS;
      if (cmd === "get_account_summary" && args?.accountId === "acc-b") {
        return { ...accB, isActiveOnClient: true };
      }
      return null;
    });

    vi.useFakeTimers();
    try {
      const { result } = renderHook(() => useAccountStore(deps));
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });

      expect(result.current.accounts.find((a) => a.id === "acc-a")?.isActiveOnClient).toBe(true);
      expect(result.current.accounts.find((a) => a.id === "acc-b")?.isActiveOnClient).toBe(false);

      const onAccountUpdated = listeners.get("qwitch://account-updated");
      expect(onAccountUpdated).toBeDefined();

      await act(async () => {
        onAccountUpdated!({ payload: "acc-b" });
        vi.advanceTimersByTime(150);
        await Promise.resolve();
        await Promise.resolve();
      });

      expect(result.current.accounts.find((a) => a.id === "acc-b")?.isActiveOnClient).toBe(true);
      expect(result.current.accounts.find((a) => a.id === "acc-a")?.isActiveOnClient).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  it("claimDailyBatch(includeUnknown=true) 对仅手动领取型的待核实账号直接执行只读查额核实", async () => {
    const { deps } = makeDeps({ isTauriRuntime: true, isTrayWindow: true });
    const doubaoUnknown: AccountSummary = {
      id: "db-1",
      toolId: "doubaowork",
      label: "豆包主号",
      uidMasked: "u_12****34",
      status: "active",
      isActiveOnClient: true,
      hasLocalSnapshot: true,
      hasApiToken: true,
      updatedAt: "2026-04-08T00:00:00Z",
      latestQuota: {
        planName: "Pro",
        claimStatus: "unknown",
        buckets: [],
        fetchedAt: "2026-04-08T00:00:00Z",
      },
    };
    const doubaoAdapter: AdapterManifest = {
      id: "doubaowork",
      name: "豆包工作",
      version: "1.0.0",
      isBuiltin: true,
      capabilities: {
        authMethods: ["local_import"],
        supportsQuotaQuery: true,
        supportsDailyClaim: true,
        supportsClientSwitch: true,
        claimRequiresClientSwitch: true,
        supportsMultiInstance: false,
      },
    };

    const refreshedQuota = {
      planName: "Pro",
      claimStatus: "claimed",
      buckets: [],
      fetchedAt: "2026-04-08T00:01:00Z",
    };

    h.invoke.mockImplementation(async (cmd: string) => {
      if (cmd === "list_adapters") return [doubaoAdapter];
      if (cmd === "list_accounts") return [doubaoUnknown];
      if (cmd === "get_action_logs") return [];
      if (cmd === "get_action_log_stats") {
        return { activeCount: 0, archivedCount: 0, failedActiveCount: 0, noiseActiveCount: 0 };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS;
      if (cmd === "refresh_account_quota") return refreshedQuota;
      return null;
    });

    const { result } = renderHook(() => useAccountStore(deps));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    await act(async () => {
      await result.current.claimDailyBatch(undefined, "doubaowork", true);
    });

    expect(h.invoke).toHaveBeenCalledWith("refresh_account_quota", { accountId: "db-1" });
    expect(deps.showToast).not.toHaveBeenCalledWith(
      expect.stringContaining("请点击「核实并领取」"),
      expect.anything()
    );
  });

  it("detect_client_status_batch 失败时按 unknown 保守回退为运行中", async () => {
    const { deps } = makeDeps({ isTauriRuntime: true });
    h.invoke.mockImplementation(async (cmd: string) => {
      if (cmd === "detect_client_status_batch") {
        throw new Error("probe timeout");
      }
      if (cmd === "list_adapters") {
        return [
          {
            id: "trae_cn",
            name: "Trae CN",
            version: "1.0.0",
            isBuiltin: true,
            capabilities: {
              authMethods: ["local_import"],
              supportsQuotaQuery: true,
              supportsDailyClaim: false,
              supportsClientSwitch: true,
              claimRequiresClientSwitch: true,
              supportsMultiInstance: false,
            },
          },
        ];
      }
      if (cmd === "list_accounts") return [];
      if (cmd === "get_action_logs") return [];
      if (cmd === "get_action_log_stats") {
        return { activeCount: 0, archivedCount: 0, failedActiveCount: 0, noiseActiveCount: 0 };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS;
      return null;
    });

    const { result } = renderHook(() => useAccountStore(deps));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    await act(async () => {
      await result.current.refreshClientStatuses(["trae_cn"]);
    });

    expect(result.current.clientStatuses.trae_cn).toEqual({
      toolId: "trae_cn",
      isRunning: true,
      runningState: "unknown",
    });
  });

  it("同账号并发增量刷新：先发后到的旧响应不覆盖新响应", async () => {
    const { deps } = makeDeps({ isTauriRuntime: true });
    const baseAccount: AccountSummary = {
      id: "acc-1",
      toolId: "trae_cn",
      label: "旧标签",
      uidMasked: "u_1***",
      status: "active",
      isActiveOnClient: false,
      hasApiToken: true,
      latestQuota: {
        claimStatus: "available",
        fetchedAt: new Date().toISOString(),
        buckets: [],
      },
      updatedAt: new Date().toISOString(),
    };
    const pendingSummaries: Array<(value: AccountSummary) => void> = [];
    h.invoke.mockImplementation(async (cmd: string) => {
      if (cmd === "list_accounts") return [baseAccount];
      if (cmd === "list_adapters") return [];
      if (cmd === "get_action_logs") return [];
      if (cmd === "get_action_log_stats") {
        return { activeCount: 0, archivedCount: 0, failedActiveCount: 0, noiseActiveCount: 0 };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS;
      if (cmd === "refresh_account_quota") return { claimStatus: "available" };
      if (cmd === "get_account_summary") {
        return new Promise<AccountSummary>((resolve) => pendingSummaries.push(resolve));
      }
      return [];
    });

    const { result } = renderHook(() => useAccountStore(deps));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(result.current.accounts[0]?.label).toBe("旧标签");

    let first!: Promise<string>;
    let second!: Promise<string>;
    await act(async () => {
      first = result.current.verifyClaimStatus("acc-1");
      second = result.current.verifyClaimStatus("acc-1");
      for (let i = 0; i < 6; i += 1) await Promise.resolve();
    });
    expect(pendingSummaries).toHaveLength(2);

    // 第二次请求先返回新数据
    await act(async () => {
      pendingSummaries[1]({ ...baseAccount, label: "新标签" });
      await second;
    });
    expect(result.current.accounts[0]?.label).toBe("新标签");

    // 第一次请求后返回旧数据：必须被丢弃，不能覆盖新状态
    await act(async () => {
      pendingSummaries[0]({ ...baseAccount, label: "旧标签" });
      await first;
    });
    expect(result.current.accounts[0]?.label).toBe("新标签");
  });
});
