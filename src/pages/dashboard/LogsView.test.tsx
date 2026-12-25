// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ActionLogItem } from "../../types/qwitch";

vi.mock("../../context/QwitchContext", () => ({
  useQwitch: () => ({
    adapters: [],
  }),
  useLogs: () => ({
    logs: [],
    logScope: "active",
    logStats: {
      activeCount: 0,
      archivedCount: 0,
      failedActiveCount: 0,
      noiseActiveCount: 0,
    },
    hasMoreLogs: false,
    loadMoreLogs: vi.fn(),
    archiveLogs: vi.fn(),
    unarchiveLogs: vi.fn(),
    deleteLogs: vi.fn(),
  }),
  useFeedback: () => ({}),
}));

import { LogsPanel } from "./LogsView";

const mkLog = (id: number): ActionLogItem => ({
  id,
  accountId: "acc-1",
  toolId: "trae_cn",
  actionType: "query",
  resultStatus: "success",
  messageSanitized: `log message ${id}`,
  createdAt: "2026-11-20T10:00:00+08:00",
});

afterEach(() => {
  cleanup();
  delete (window as unknown as Record<string, unknown>).scrollY;
});

describe("LogsPanel", () => {
  it("exposes selection state through role=checkbox / aria-checked", () => {
    const items = [mkLog(1), mkLog(2)];
    const toggle = vi.fn();
    render(
      <LogsPanel
        currentLogTotal={2}
        filteredLogs={items}
        groupedLogs={[{ day: "今天", items }]}
        selectedLogIds={[1]}
        setConfirmLogAction={vi.fn()}
        toggleSelectLog={toggle}
      />
    );
    const boxes = screen.getAllByRole("checkbox");
    expect(boxes).toHaveLength(2);
    expect(boxes[0].getAttribute("aria-checked")).toBe("true");
    expect(boxes[1].getAttribute("aria-checked")).toBe("false");
    fireEvent.click(boxes[1]);
    expect(toggle).toHaveBeenCalledWith(2);
  });

  it("virtualizes large log lists instead of mounting every row", () => {
    const items = Array.from({ length: 500 }, (_, index) => mkLog(index + 1));
    render(
      <LogsPanel
        currentLogTotal={500}
        filteredLogs={items}
        groupedLogs={[{ day: "今天", items }]}
        selectedLogIds={[]}
        setConfirmLogAction={vi.fn()}
        toggleSelectLog={vi.fn()}
      />
    );
    const boxes = screen.getAllByRole("checkbox");
    expect(boxes.length).toBeGreaterThan(0);
    expect(boxes.length).toBeLessThan(100);
    expect(screen.getByText("log message 1")).toBeTruthy();
  });

  it("renders no checkboxes when there are no logs", () => {
    render(
      <LogsPanel
        currentLogTotal={0}
        filteredLogs={[]}
        groupedLogs={[]}
        selectedLogIds={[]}
        setConfirmLogAction={vi.fn()}
        toggleSelectLog={vi.fn()}
      />
    );
    expect(screen.queryAllByRole("checkbox")).toHaveLength(0);
  });

  it("日期表头滚出虚拟窗口后仍保留吸顶表头", async () => {
    const originalScrollY = Object.getOwnPropertyDescriptor(window, "scrollY");
    const originalGetBoundingClientRect = Element.prototype.getBoundingClientRect;
    let mockScrollY = 0;
    Object.defineProperty(window, "scrollY", {
      configurable: true,
      get: () => mockScrollY,
    });
    Element.prototype.getBoundingClientRect = function () {
      return {
        top: -mockScrollY,
        bottom: 0,
        height: 0,
        width: 0,
        left: 0,
        right: 0,
        x: 0,
        y: -mockScrollY,
        toJSON: () => ({}),
      } as DOMRect;
    };
    try {
      const items = Array.from({ length: 500 }, (_, index) => mkLog(index + 1));
      render(
        <LogsPanel
          currentLogTotal={500}
          filteredLogs={items}
          groupedLogs={[{ day: "今天", items }]}
          selectedLogIds={[]}
          setConfirmLogAction={vi.fn()}
          toggleSelectLog={vi.fn()}
        />
      );
      expect(screen.getByText("今天")).toBeTruthy();

      mockScrollY = 5000;
      window.dispatchEvent(new Event("scroll"));

      await waitFor(() => {
        expect(screen.getByText("今天")).toBeTruthy();
        expect(screen.queryByText("log message 1")).toBeNull();
      });
    } finally {
      Element.prototype.getBoundingClientRect = originalGetBoundingClientRect;
      if (originalScrollY) {
        Object.defineProperty(window, "scrollY", originalScrollY);
      } else {
        delete (window as unknown as Record<string, unknown>).scrollY;
      }
    }
  });
});
