import { describe, expect, it } from "vitest";
import {
  DEFAULT_APP_SETTINGS,
  buildSettingsSavePayload,
  normalizeAppSettings,
  sanitizeAppSettingsPatch,
  sanitizeNonNegativeInt,
} from "./settingsUtils";

describe("settingsUtils", () => {
  it("sanitizes non-negative integers and rejects NaN/Infinity/negative floats", () => {
    expect(sanitizeNonNegativeInt(undefined, 42)).toBe(42);
    expect(sanitizeNonNegativeInt(Number.NaN, 15)).toBe(15);
    expect(sanitizeNonNegativeInt(Number.POSITIVE_INFINITY, 15)).toBe(15);
    expect(sanitizeNonNegativeInt(-12.8, 15)).toBe(0);
    expect(sanitizeNonNegativeInt(12.9, 15)).toBe(12);
    expect(sanitizeNonNegativeInt(0, 15)).toBe(0);
  });

  it("normalizes missing or invalid settings against fallback defaults", () => {
    const normalized = normalizeAppSettings(
      {
        jitterMinMs: -50,
        jitterMaxMs: 4200.7,
        logArchiveAfterDays: Number.NaN,
        logMaxActiveCount: -5,
        autoRefreshIntervalMinutes: 30.4,
        theme: "unknown" as unknown as "system",
      },
      DEFAULT_APP_SETTINGS
    );

    expect(normalized.jitterMinMs).toBe(0);
    expect(normalized.jitterMaxMs).toBe(4200);
    expect(normalized.logArchiveAfterDays).toBe(DEFAULT_APP_SETTINGS.logArchiveAfterDays);
    expect(normalized.logMaxActiveCount).toBe(0);
    expect(normalized.autoRefreshIntervalMinutes).toBe(30);
    expect(normalized.theme).toBe("system");
    expect(normalized.autoRefreshOnStartup).toBe(false);
  });

  it("sanitizes numeric fields in partial patches", () => {
    const patch = sanitizeAppSettingsPatch({
      jitterMinMs: Number.NaN,
      jitterMaxMs: -1,
      logArchiveAfterDays: 7.9,
      logMaxActiveCount: Number.NaN,
      autoRefreshIntervalMinutes: -10,
      theme: "dark",
    });

    expect(patch).toEqual({
      jitterMinMs: 500,
      jitterMaxMs: 0,
      logArchiveAfterDays: 7,
      logMaxActiveCount: 0,
      autoRefreshIntervalMinutes: 0,
      theme: "dark",
    });
  });

  it("isolates persisted settings from unrelated unsaved form drafts", () => {
    const persisted = normalizeAppSettings({
      ...DEFAULT_APP_SETTINGS,
      jitterMinMs: 1500,
      jitterMaxMs: 3500,
      logArchiveAfterDays: 14,
      logMaxActiveCount: 200,
      autoRefreshOnStartup: false,
      autoRefreshIntervalMinutes: 30,
      closeToTray: true,
    });

    const payload = buildSettingsSavePayload({ theme: "dark" }, persisted);

    expect(payload.theme).toBe("dark");
    expect(payload.jitterMinMs).toBe(1500);
    expect(payload.jitterMaxMs).toBe(3500);
    expect(payload.logArchiveAfterDays).toBe(14);
    expect(payload.logMaxActiveCount).toBe(200);
    expect(payload.autoRefreshIntervalMinutes).toBe(30);
    expect(payload.closeToTray).toBe(true);
  });

  it("ignores legacy hideDockIcon field when normalizing persisted settings", () => {
    const legacyRaw = {
      ...DEFAULT_APP_SETTINGS,
      hideDockIcon: true,
    } as Partial<typeof DEFAULT_APP_SETTINGS>;
    const normalized = normalizeAppSettings(legacyRaw);

    expect(normalized.closeToTray).toBe(true);
    expect("hideDockIcon" in normalized).toBe(false);
    expect(normalized.trustedAdapterHashes).toEqual({});
  });

  it("normalizes and clamps quota alert and capsule settings safely", () => {
    const defaults = normalizeAppSettings({});
    expect(defaults.quotaAlertEnabled).toBe(false);
    expect(defaults.quotaAlertThresholdPercent).toBe(20);
    expect(defaults.quotaRecoveryAlertEnabled).toBe(true);
    expect(defaults.capsuleEnabled).toBe(false);
    expect(defaults.capsuleExcludeFromCapture).toBe(false);
    expect(defaults.capsulePinned).toBe(false);
    expect(defaults.capsulePosition).toBeNull();

    const low = normalizeAppSettings({ quotaAlertThresholdPercent: 1 });
    expect(low.quotaAlertThresholdPercent).toBe(5);
    const high = normalizeAppSettings({ quotaAlertThresholdPercent: 90 });
    expect(high.quotaAlertThresholdPercent).toBe(50);

    const patch = sanitizeAppSettingsPatch({ quotaAlertThresholdPercent: 80 });
    expect(patch.quotaAlertThresholdPercent).toBe(50);
  });

  it("carries capsule runtime fields through unrelated save payloads", () => {
    const persisted = normalizeAppSettings({
      ...DEFAULT_APP_SETTINGS,
      capsuleEnabled: true,
      capsulePinned: true,
      capsulePosition: {
        x: 120,
        y: 240,
        edgeDocked: "left",
        monitorName: "Built-in",
      },
    });
    expect(persisted.capsulePinned).toBe(true);

    const payload = buildSettingsSavePayload({ theme: "dark" }, persisted);
    expect(payload.theme).toBe("dark");
    expect(payload.capsuleEnabled).toBe(true);
    expect(payload.capsulePinned).toBe(true);
    expect(payload.capsulePosition).toEqual({
      x: 120,
      y: 240,
      edgeDocked: "left",
      monitorName: "Built-in",
    });
  });

  it("preserves trustedAdapterHashes across unrelated partial saves", () => {
    const persisted = normalizeAppSettings({
      ...DEFAULT_APP_SETTINGS,
      trustedAdapters: ["custom_tool"],
      trustedAdapterHashes: { custom_tool: "abc123" },
    });

    const payload = buildSettingsSavePayload({ theme: "dark" }, persisted);
    expect(payload.trustedAdapters).toEqual(["custom_tool"]);
    expect(payload.trustedAdapterHashes).toEqual({ custom_tool: "abc123" });
  });
});
