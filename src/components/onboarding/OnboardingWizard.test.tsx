// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { getResolvedLocale, setGlobalLocale } from "../../i18n";
import type { PluginItemDto } from "../../types/plugin";
import { OnboardingWizard } from "./OnboardingWizard";
import {
  ONBOARDING_STORAGE_KEY,
  isOnboardingCompleted,
  markOnboardingCompleted,
  shouldBackfillLegacyOnboarding,
} from "./onboardingPresets";

const h = vi.hoisted(() => ({
  invoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: h.invoke,
  isTauri: () => false,
}));

function makePlugin(
  partial: Partial<PluginItemDto> & Pick<PluginItemDto, "id" | "name" | "kind">
): PluginItemDto {
  return {
    version: "1.0.0",
    order: 1,
    transport: "builtin",
    source: "builtin",
    enabled: true,
    added: true,
    overridesBuiltin: false,
    shortTagline: `${partial.name} tagline`,
    brand: { shortTagline: `${partial.name} tagline` },
    reasoningEfforts: [],
    wireProtocols: partial.kind === "egress" ? ["openai_chat"] : ["anthropic_messages"],
    permissions: [],
    ...partial,
  };
}

const MOCK_PLUGINS: PluginItemDto[] = [
  makePlugin({
    id: "codex_sub",
    name: "Codex Subscription",
    kind: "egress",
    added: false,
    enabled: false,
    accountCapabilities: {
      supportsQuotaQuery: true,
      supportsDailyClaim: false,
      supportsClientSwitch: true,
      claimRequiresClientSwitch: false,
      supportsMultiInstance: false,
      concurrentWithDesktopClient: true,
      tokenSwitch: "never",
      localSnapshotTokenFiles: [],
    },
  }),
  makePlugin({
    id: "github_copilot",
    name: "GitHub Copilot",
    kind: "egress",
    added: false,
    enabled: false,
  }),
  makePlugin({
    id: "trae_cn",
    name: "Trae CN",
    kind: "egress",
    added: true,
    enabled: true,
  }),
  makePlugin({
    id: "claude_code",
    name: "Claude Code CLI",
    kind: "ingress",
    added: false,
    enabled: false,
  }),
  makePlugin({
    id: "dsh",
    name: "DeepSeek Harness",
    kind: "ingress",
    added: true,
    enabled: true,
  }),
];

const WELCOME_TITLE = "Bring your scattered AI subscriptions into one local workbench";

describe("OnboardingWizard", () => {
  beforeEach(() => {
    setGlobalLocale("en", false);
    window.localStorage.removeItem(ONBOARDING_STORAGE_KEY);
    h.invoke.mockReset();
    h.invoke.mockImplementation(async (cmd: string) => {
      if (cmd === "list_plugins_cmd") return MOCK_PLUGINS;
      return MOCK_PLUGINS;
    });
  });

  afterEach(() => {
    cleanup();
    setGlobalLocale("zh-CN", false);
    window.localStorage.removeItem(ONBOARDING_STORAGE_KEY);
  });

  it("renders presets, shows detected agent badge on step 3, and applies plugin diff on finish", async () => {
    const onComplete = vi.fn();
    const onSkip = vi.fn();

    render(
      <OnboardingWizard
        open
        isTauriRuntime
        detectedAgentIds={new Set(["claude_code"])}
        onComplete={onComplete}
        onSkip={onSkip}
      />
    );

    // Step 1: Welcome & Quick Preset
    await waitFor(() => {
      expect(screen.getByText(WELCOME_TITLE)).toBeTruthy();
    });
    expect(screen.getByText("1 detected")).toBeTruthy();

    // Advance to Step 2: Subscriptions (and verify Live Local Topology rail)
    fireEvent.click(screen.getByRole("button", { name: /Continue/i }));
    await waitFor(() => {
      expect(screen.getByText("Select your AI subscriptions")).toBeTruthy();
    });
    expect(screen.getByText("Live Local Topology")).toBeTruthy();

    // Advance to Step 3: Agents
    fireEvent.click(screen.getByRole("button", { name: /Continue/i }));
    await waitFor(() => {
      expect(screen.getByText("Select coding Agents to wire")).toBeTruthy();
    });
    expect(screen.getByText("Detected locally")).toBeTruthy();

    // Finish Setup: should add codex_sub, github_copilot, claude_code and remove trae_cn, dsh
    fireEvent.click(screen.getByRole("button", { name: /Finish Setup/i }));

    await waitFor(() => {
      expect(onComplete).toHaveBeenCalledTimes(1);
    });

    expect(h.invoke).toHaveBeenCalledWith("add_plugin_cmd", { pluginId: "codex_sub" });
    expect(h.invoke).toHaveBeenCalledWith("add_plugin_cmd", { pluginId: "github_copilot" });
    expect(h.invoke).toHaveBeenCalledWith("add_plugin_cmd", { pluginId: "claude_code" });
    expect(h.invoke).toHaveBeenCalledWith("remove_plugin_cmd", {
      pluginId: "trae_cn",
      purgeData: false,
    });
    expect(h.invoke).toHaveBeenCalledWith("remove_plugin_cmd", {
      pluginId: "dsh",
      purgeData: false,
    });
    expect(window.localStorage.getItem(ONBOARDING_STORAGE_KEY)).toBe("1");
  });

  it("中途失败时按逆序回滚已生效的插件变更，且不写完成标记", async () => {
    const onComplete = vi.fn();
    const onSkip = vi.fn();
    const onToast = vi.fn();
    h.invoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "list_plugins_cmd") return MOCK_PLUGINS;
      if (cmd === "remove_plugin_cmd" && args?.pluginId === "trae_cn") {
        throw new Error("ERR_PLUGIN_REMOVE_FAILED");
      }
      return MOCK_PLUGINS;
    });

    render(
      <OnboardingWizard
        open
        isTauriRuntime
        detectedAgentIds={new Set(["claude_code"])}
        onComplete={onComplete}
        onSkip={onSkip}
        onToast={onToast}
      />
    );

    await waitFor(() => {
      expect(screen.getByText(WELCOME_TITLE)).toBeTruthy();
    });
    fireEvent.click(screen.getByRole("button", { name: /Continue/i }));
    await waitFor(() => {
      expect(screen.getByText("Select your AI subscriptions")).toBeTruthy();
    });
    fireEvent.click(screen.getByRole("button", { name: /Continue/i }));
    await waitFor(() => {
      expect(screen.getByText("Select coding Agents to wire")).toBeTruthy();
    });
    fireEvent.click(screen.getByRole("button", { name: /Finish Setup/i }));

    await waitFor(() => {
      expect(h.invoke).toHaveBeenCalledWith("remove_plugin_cmd", {
        pluginId: "codex_sub",
        purgeData: false,
      });
    });
    expect(h.invoke).toHaveBeenCalledWith("remove_plugin_cmd", {
      pluginId: "github_copilot",
      purgeData: false,
    });
    expect(onComplete).not.toHaveBeenCalled();
    expect(onToast).toHaveBeenCalledWith(expect.any(String), "error");
    expect(window.localStorage.getItem(ONBOARDING_STORAGE_KEY)).toBeNull();
  });

  it("完成标记按版本号存储，存量补标仅在从未有记录时生效", () => {
    expect(isOnboardingCompleted(true)).toBe(false);
    expect(shouldBackfillLegacyOnboarding()).toBe(true);
    markOnboardingCompleted();
    expect(window.localStorage.getItem(ONBOARDING_STORAGE_KEY)).toBe("1");
    expect(isOnboardingCompleted(true)).toBe(true);
    expect(shouldBackfillLegacyOnboarding()).toBe(false);
  });

  it("skips without mutating plugins", async () => {
    const onComplete = vi.fn();
    const onSkip = vi.fn();

    render(
      <OnboardingWizard
        open
        isTauriRuntime
        detectedAgentIds={new Set()}
        onComplete={onComplete}
        onSkip={onSkip}
      />
    );

    await waitFor(() => {
      expect(screen.getByText(WELCOME_TITLE)).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("button", { name: /Skip setup/i }));
    expect(onSkip).toHaveBeenCalledTimes(1);
    expect(onComplete).not.toHaveBeenCalled();
    expect(h.invoke).not.toHaveBeenCalledWith("add_plugin_cmd", expect.anything());
    expect(h.invoke).not.toHaveBeenCalledWith("remove_plugin_cmd", expect.anything());
    expect(window.localStorage.getItem(ONBOARDING_STORAGE_KEY)).toBe("1");
  });

  it("shows a meaningful empty state in the detected preset when no client is detected", async () => {
    render(
      <OnboardingWizard
        open
        isTauriRuntime
        detectedAgentIds={new Set()}
        onComplete={vi.fn()}
        onSkip={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText(WELCOME_TITLE)).toBeTruthy();
    });

    expect(screen.getByText(/No installed clients detected yet/i)).toBeTruthy();

    // The topology preview is visible from step 0 onwards, not only from step 1.
    expect(screen.getByText("Live Local Topology")).toBeTruthy();
  });

  it("renders an empty state for the upstream section when nothing is selected", async () => {
    render(
      <OnboardingWizard
        open
        isTauriRuntime
        detectedAgentIds={new Set()}
        onComplete={vi.fn()}
        onSkip={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText(WELCOME_TITLE)).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("button", { name: /Continue/i }));
    await waitFor(() => {
      expect(screen.getByText("Select your AI subscriptions")).toBeTruthy();
    });

    // Select everything visible first, then clear it: the rail must fall back to an empty state.
    fireEvent.click(screen.getByRole("button", { name: /Select visible/i }));
    await waitFor(() => {
      expect(screen.getByRole("button", { name: /Clear visible/i })).toBeTruthy();
    });
    fireEvent.click(screen.getByRole("button", { name: /Clear visible/i }));

    await waitFor(() => {
      expect(screen.getByText("No subscription sources yet")).toBeTruthy();
    });
  });

  it("switches the starting preset from the compact preset list", async () => {
    render(
      <OnboardingWizard
        open
        isTauriRuntime
        detectedAgentIds={new Set()}
        onComplete={vi.fn()}
        onSkip={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText(WELCOME_TITLE)).toBeTruthy();
    });

    // 起点预设是单选语义：同一时刻只有一行处于按下态。
    const globalRow = screen.getByRole("button", { name: /Global Developer Stack/i });
    const allRow = screen.getByRole("button", { name: /Everything Enabled/i });
    expect(globalRow.getAttribute("aria-pressed")).toBe("true");
    expect(allRow.getAttribute("aria-pressed")).toBe("false");

    fireEvent.click(allRow);

    await waitFor(() => {
      expect(allRow.getAttribute("aria-pressed")).toBe("true");
    });
    expect(globalRow.getAttribute("aria-pressed")).toBe("false");

    // 底栏计数跟随新选择：夹具里 3 个订阅源 + 2 个 Agent 全部启用。
    expect(screen.getByText(/3 subscriptions/)).toBeTruthy();
  });

  it("does not silently skip when pressing Escape on the first step", async () => {
    const onSkip = vi.fn();
    const onComplete = vi.fn();

    render(
      <OnboardingWizard
        open
        isTauriRuntime
        detectedAgentIds={new Set()}
        onComplete={onComplete}
        onSkip={onSkip}
      />
    );

    await waitFor(() => {
      expect(screen.getByText(WELCOME_TITLE)).toBeTruthy();
    });

    fireEvent.keyDown(window, { key: "Escape" });

    expect(onSkip).not.toHaveBeenCalled();
    expect(onComplete).not.toHaveBeenCalled();
    expect(window.localStorage.getItem(ONBOARDING_STORAGE_KEY)).toBeNull();

    // The wizard explains what skipping does instead of silently bailing out.
    await waitFor(() => {
      expect(screen.getByText(/Skipping keeps the defaults/i)).toBeTruthy();
    });
  });

  it("exposes the narrow-window selection summary and a keyboard-navigable step tablist", async () => {
    render(
      <OnboardingWizard
        open
        isTauriRuntime
        detectedAgentIds={new Set(["claude_code"])}
        onComplete={vi.fn()}
        onSkip={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText(WELCOME_TITLE)).toBeTruthy();
    });

    // Narrow windows lose the topology rail, so a summary must stay visible.
    expect(screen.getByText("Current selection")).toBeTruthy();
    expect(screen.getByText("Review selection")).toBeTruthy();

    // The step indicator follows tablist semantics and supports arrow keys.
    const tablist = screen.getByRole("tablist");
    expect(tablist).toBeTruthy();
    const tabs = screen.getAllByRole("tab");
    expect(tabs).toHaveLength(3);
    expect(tabs[0].getAttribute("aria-selected")).toBe("true");

    fireEvent.keyDown(tablist, { key: "ArrowRight" });
    await waitFor(() => {
      expect(screen.getByText("Select your AI subscriptions")).toBeTruthy();
    });
  });

  it("preserves Step 0 content visibility when navigating forward to Step 1 and back to Step 0", async () => {
    render(
      <OnboardingWizard
        open
        isTauriRuntime
        detectedAgentIds={new Set()}
        onComplete={vi.fn()}
        onSkip={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText(WELCOME_TITLE)).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("button", { name: /Continue/i }));
    await waitFor(() => {
      expect(screen.getByText("Select your AI subscriptions")).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("button", { name: /Back/i }));
    await waitFor(() => {
      expect(screen.getByText(WELCOME_TITLE)).toBeTruthy();
    });

    const globalRow = screen.getByRole("button", { name: /Global Developer Stack/i });
    expect(globalRow).toBeTruthy();
    await waitFor(() => {
      let el: HTMLElement | null = globalRow;
      while (el) {
        expect(el.style.opacity).not.toBe("0");
        el = el.parentElement;
      }
    });
  });

  it("delegates language selection to onSelectLocale when provided and falls back to setGlobalLocale", async () => {
    const onSelectLocale = vi.fn();

    const { rerender } = render(
      <OnboardingWizard
        open
        isTauriRuntime
        detectedAgentIds={new Set()}
        onSelectLocale={onSelectLocale}
        onComplete={vi.fn()}
        onSkip={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText(WELCOME_TITLE)).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("button", { name: "简" }));
    expect(onSelectLocale).toHaveBeenCalledTimes(1);
    expect(onSelectLocale).toHaveBeenCalledWith("zh-CN");

    // Without onSelectLocale, clicking a language button updates global locale directly.
    rerender(
      <OnboardingWizard
        open
        isTauriRuntime
        detectedAgentIds={new Set()}
        onComplete={vi.fn()}
        onSkip={vi.fn()}
      />
    );

    fireEvent.click(screen.getByRole("button", { name: "繁" }));
    expect(getResolvedLocale()).toBe("zh-TW");
  });

  it("renders migration backup strip on Step 0 when onRestoreBackup is provided", async () => {
    const onRestoreBackup = vi.fn();
    const { rerender } = render(
      <OnboardingWizard
        open
        isTauriRuntime
        detectedAgentIds={new Set()}
        onRestoreBackup={onRestoreBackup}
        onComplete={vi.fn()}
        onSkip={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText(WELCOME_TITLE)).toBeTruthy();
    });

    const migrateBtn = screen.getByRole("button", { name: /Migrating from another machine/i });
    fireEvent.click(migrateBtn);
    expect(onRestoreBackup).toHaveBeenCalledTimes(1);

    rerender(
      <OnboardingWizard
        open
        isTauriRuntime
        detectedAgentIds={new Set()}
        onComplete={vi.fn()}
        onSkip={vi.fn()}
      />
    );
    expect(screen.queryByRole("button", { name: /Migrating from another machine/i })).toBeNull();
  });

  it("does not reset current step or selections when detectedAgentIds updates in background", async () => {
    const onComplete = vi.fn();
    const onSkip = vi.fn();

    const { rerender } = render(
      <OnboardingWizard
        open
        isTauriRuntime
        detectedAgentIds={new Set()}
        onComplete={onComplete}
        onSkip={onSkip}
      />
    );

    await waitFor(() => {
      expect(screen.getByText(WELCOME_TITLE)).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("button", { name: /Continue/i }));
    await waitFor(() => {
      expect(screen.getByText("Select your AI subscriptions")).toBeTruthy();
    });

    rerender(
      <OnboardingWizard
        open
        isTauriRuntime
        detectedAgentIds={new Set(["claude_code"])}
        onComplete={onComplete}
        onSkip={onSkip}
      />
    );

    expect(screen.getByText("Select your AI subscriptions")).toBeTruthy();
    expect(screen.queryByText(WELCOME_TITLE)).toBeNull();
  });

  it("disables Continue and allows Retry when list_plugins_cmd rejects", async () => {
    let fail = true;
    h.invoke.mockImplementation((cmd: string) => {
      if (cmd === "list_plugins_cmd") {
        if (fail) return Promise.reject(new Error("boom"));
        return Promise.resolve(MOCK_PLUGINS);
      }
      return Promise.resolve([]);
    });

    const onComplete = vi.fn();
    render(
      <OnboardingWizard
        open
        isTauriRuntime
        detectedAgentIds={new Set()}
        onComplete={onComplete}
        onSkip={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByRole("alert")).toBeTruthy();
    });
    const continueBtn = screen.getByRole("button", { name: /Continue/i }) as HTMLButtonElement;
    expect(continueBtn.disabled).toBe(true);
    expect(onComplete).not.toHaveBeenCalled();

    fail = false;
    fireEvent.click(screen.getByRole("button", { name: /Retry/i }));
    await waitFor(() => {
      expect(screen.queryByRole("alert")).toBeNull();
      expect((screen.getByRole("button", { name: /Continue/i }) as HTMLButtonElement).disabled).toBe(
        false
      );
    });
  });
});
