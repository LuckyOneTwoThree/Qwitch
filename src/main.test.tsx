// @vitest-environment jsdom
import React from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const renderMock = vi.fn();
vi.mock("react-dom/client", () => ({
  default: { createRoot: vi.fn(() => ({ render: renderMock })) },
}));
vi.mock("./App", () => ({ default: () => <div>app</div> }));
vi.mock("./components/ui/ErrorBoundary", () => ({
  ErrorBoundary: ({ children }: { children: React.ReactNode }) => <>{children}</>,
}));
vi.mock("./data/mockStoreLoader", () => ({ getMockPlugins: () => [] }));
vi.mock("./domain/pluginCatalog", () => ({ loadPluginCatalog: vi.fn(async () => {}) }));
vi.mock("./i18n", () => ({
  ensureLocaleLoaded: vi.fn(async () => {}),
  getResolvedLocale: () => "zh-CN",
  isLocaleLoadFailed: () => false,
  retryLocaleLoad: vi.fn(async () => {}),
  subscribeLocale: vi.fn(() => () => {}),
  t: (key: string) => key,
}));

describe("启动兜底", () => {
  beforeEach(() => {
    vi.resetModules();
    renderMock.mockClear();
    document.head.innerHTML = "";
    document.body.innerHTML = '<div id="root"></div>';
  });

  afterEach(() => {
    vi.restoreAllMocks();
    document.head.innerHTML = "";
    document.body.innerHTML = "";
  });

  it("样式表加载失败时仍挂载 React，并给出可读的降级提示", async () => {
    const originalAppend = document.head.appendChild.bind(document.head);
    vi.spyOn(document.head, "appendChild").mockImplementation((node: Node) => {
      if (node instanceof HTMLLinkElement) {
        queueMicrotask(() => {
          node.onerror?.(new Event("error"));
        });
        return node;
      }
      return originalAppend(node);
    });

    await import("./main");

    await vi.waitFor(() => {
      expect(renderMock).toHaveBeenCalledTimes(1);
    });
    const notice = document.getElementById("qwitch-stylesheet-fallback");
    expect(notice?.textContent).toBe("app.stylesheetLoadFailed");
    expect(notice?.getAttribute("role")).toBe("alert");
  });
});
