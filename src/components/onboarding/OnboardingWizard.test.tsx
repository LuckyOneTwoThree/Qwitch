// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { setGlobalLocale } from "../../i18n";
import type { PluginItemDto } from "../../types/plugin";
import { OnboardingWizard } from "./OnboardingWizard";
import { ONBOARDING_STORAGE_KEY } from "./onboardingPresets";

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
      expect(screen.getByText("Welcome to Qwitch")).toBeTruthy();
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
      expect(screen.getByText("Welcome to Qwitch")).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("button", { name: /Skip for now/i }));
    expect(onSkip).toHaveBeenCalledTimes(1);
    expect(onComplete).not.toHaveBeenCalled();
    expect(h.invoke).not.toHaveBeenCalledWith("add_plugin_cmd", expect.anything());
    expect(h.invoke).not.toHaveBeenCalledWith("remove_plugin_cmd", expect.anything());
    expect(window.localStorage.getItem(ONBOARDING_STORAGE_KEY)).toBe("1");
  });
});
