// @vitest-environment jsdom
import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const h = vi.hoisted(() => ({
  useQwitch: vi.fn(),
}));

vi.mock("../context/QwitchContext", () => ({
  useQwitch: h.useQwitch,
  useFeedback: h.useQwitch,
}));

import { AccountStatusBadge, ClaimStatusBadge } from "../components/StatusBadge";
import { UpdateBanner } from "../components/UpdateBanner";
import { formatRelativeSyncTime } from "../domain/time";
import { setGlobalLocale, useI18n } from "./index";

afterEach(() => {
  cleanup();
  setGlobalLocale("zh-CN", false);
});

beforeEach(() => {
  h.useQwitch.mockReset();
  h.useQwitch.mockReturnValue({
    isTauriRuntime: true,
    showToast: vi.fn(),
    updateInfo: {
      updateAvailable: true,
      currentVersion: "0.9.9",
      latestVersion: "1.0.0",
      releaseUrl: "https://example.com/releases/v1.0.0",
      releaseNotes: "",
      assetName: "Qwitch_1.0.0_x64.dmg",
      assetUrl: "https://example.com/Qwitch_1.0.0_x64.dmg",
      assetSize: 1024,
      checksumsUrl: "https://example.com/SHA256SUMS.txt",
      strategy: "auto_install",
      platformLabel: "macOS",
      canAutoInstall: true,
      hint: "",
    },
  });
});

describe("localized component rendering", () => {
  it("re-renders status badges when the global locale changes", () => {
    setGlobalLocale("en", false);
    render(<AccountStatusBadge status="expired" />);
    expect(screen.getByText("Expired")).toBeTruthy();

    act(() => setGlobalLocale("zh-TW", false));
    expect(screen.getByText("憑證過期")).toBeTruthy();

    act(() => setGlobalLocale("zh-CN", false));
    expect(screen.getByText("凭据过期")).toBeTruthy();
  });

  it("localizes derived claim states without remounting", () => {
    setGlobalLocale("zh-TW", false);
    render(<ClaimStatusBadge status="available" />);
    expect(screen.getByText("今日待領")).toBeTruthy();

    act(() => setGlobalLocale("en", false));
    expect(screen.getByText("Claimable")).toBeTruthy();
  });

  it("updates the update banner copy and primary action label on switch", () => {
    setGlobalLocale("en", false);
    render(<UpdateBanner onOpenSettings={() => {}} />);
    expect(screen.getByText(/Update available/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "Update to v1.0.0" })).toBeTruthy();

    act(() => setGlobalLocale("zh-TW", false));
    expect(screen.getByText(/發現新版本/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "立即更新到 v1.0.0" })).toBeTruthy();
  });

  it("keeps useI18n helper references stable across re-renders and formats relative sync time in all locales", () => {
    const snapshots: Array<ReturnType<typeof useI18n>> = [];
    function Probe({ tick }: { tick: number }) {
      const ctx = useI18n();
      snapshots.push(ctx);
      return <span data-testid="probe">{`${tick}:${ctx.locale}:${ctx.resolvedLocale}`}</span>;
    }

    setGlobalLocale("en", false);
    const { rerender } = render(<Probe tick={1} />);
    rerender(<Probe tick={2} />);
    expect(snapshots[0].t).toBe(snapshots[1].t);
    expect(snapshots[0].formatNumber).toBe(snapshots[1].formatNumber);

    act(() => setGlobalLocale("system", false));
    expect(snapshots[snapshots.length - 1].locale).toBe("system");

    const now = Date.parse("2026-03-15T02:00:00.000Z");
    setGlobalLocale("en", false);
    expect(formatRelativeSyncTime("2026-03-10T01:30:00.000Z", now)).toBe("Mar 10");
    setGlobalLocale("zh-TW", false);
    expect(formatRelativeSyncTime("2026-03-15T01:59:30.000Z", now)).toBe("剛剛");
  });
});
