// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { AgentBackendNotice } from "./RoutingPlansWorkspace";

const STORAGE_KEY = "qwitch.doubaowork.agentBackendNoticeCollapsed";

describe("AgentBackendNotice（豆包工作：云 Agent 而非模型接口）", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });
  afterEach(() => {
    cleanup();
    window.localStorage.clear();
  });

  it("默认展开，并把「不是模型接口 / 可能读写文件 / 仅纯文本」讲清楚", () => {
    render(<AgentBackendNotice />);

    const notice = screen.getByTestId("agent-backend-notice");
    expect(notice).toBeTruthy();
    const text = notice.textContent ?? "";
    // 三件必须说清楚的事：不是模型接口、会自主执行、只收纯文本
    expect(text).toContain("不是模型接口");
    expect(text).toContain("自主 Agent");
    expect(text).toContain("纯文本");
    // 关闭按钮必须在，否则用户无法收起
    expect(screen.getByTestId("agent-backend-notice-collapse")).toBeTruthy();
  });

  it("折叠后压缩为一行摘要，并记住选择", () => {
    render(<AgentBackendNotice />);
    fireEvent.click(screen.getByTestId("agent-backend-notice-collapse"));

    expect(screen.queryByTestId("agent-backend-notice")).toBeNull();
    const collapsed = screen.getByTestId("agent-backend-notice-expand");
    expect(collapsed.textContent).toContain("云 Agent");
    expect(window.localStorage.getItem(STORAGE_KEY)).toBe("1");
  });

  it("已折叠时再次挂载（刷新/切回）仍保持折叠", () => {
    window.localStorage.setItem(STORAGE_KEY, "1");
    render(<AgentBackendNotice />);

    expect(screen.queryByTestId("agent-backend-notice")).toBeNull();
    expect(screen.getByTestId("agent-backend-notice-expand")).toBeTruthy();
  });

  it("从折叠态展开后写回未折叠", () => {
    window.localStorage.setItem(STORAGE_KEY, "1");
    render(<AgentBackendNotice />);
    fireEvent.click(screen.getByTestId("agent-backend-notice-expand"));

    expect(screen.getByTestId("agent-backend-notice")).toBeTruthy();
    expect(window.localStorage.getItem(STORAGE_KEY)).toBe("0");
  });

  it("localStorage 不可用时仍然渲染提示，不抛错", () => {
    const original = window.localStorage.getItem;
    Object.defineProperty(window, "localStorage", {
      configurable: true,
      value: {
        getItem: () => {
          throw new Error("blocked");
        },
        setItem: () => {
          throw new Error("blocked");
        },
        removeItem: () => {},
        clear: () => {},
      },
    });
    try {
      expect(() => render(<AgentBackendNotice />)).not.toThrow();
      expect(screen.getByTestId("agent-backend-notice")).toBeTruthy();
      // 折叠在存储失败时仍应生效（只是不记忆）
      expect(() =>
        fireEvent.click(screen.getByTestId("agent-backend-notice-collapse"))
      ).not.toThrow();
      expect(screen.getByTestId("agent-backend-notice-expand")).toBeTruthy();
    } finally {
      Object.defineProperty(window, "localStorage", {
        configurable: true,
        value: { getItem: original, setItem: () => {}, removeItem: () => {}, clear: () => {} },
      });
    }
  });
});
