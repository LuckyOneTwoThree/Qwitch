// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MOCK_ADAPTERS } from "../../data/mockStore";
import type { AccountSummary } from "../../types/qwitch";

const h = vi.hoisted(() => ({ useQwitch: vi.fn(), useLogs: vi.fn(), useFeedback: vi.fn() }));
vi.mock("../../context/QwitchContext", () => ({
  useQwitch: h.useQwitch,
  useLogs: h.useLogs,
  useFeedback: h.useFeedback,
}));

import { AccountDrawer } from "./AccountDrawer";

afterEach(() => {
  cleanup();
  // 清掉测试临时插入的上层弹窗节点，避免跨用例污染 querySelector 判断
  document.querySelectorAll("[data-test-overlay]").forEach((el) => el.remove());
});

const account: AccountSummary = {
  id: "acc-drawer-1",
  toolId: "trae_cn",
  label: "抽屉测试账号",
  uidMasked: "u_9999****zz",
  status: "active",
  isActiveOnClient: false,
  latestQuota: {
    claimStatus: "available",
    fetchedAt: new Date().toISOString(),
    buckets: [
      {
        key: "fast_requests",
        label: "快速请求额度",
        used: 10,
        total: 100,
        remaining: 90,
        unit: "次",
      },
    ],
  },
  updatedAt: new Date().toISOString(),
};

// 显式标注 mock 的入参/返回类型：vi.fn() 默认推导为
// Mock<Procedure | Constructable>，无法赋给 () => void 的回调形参，
// 会在 tsc 阶段报错（连带使 npm run build 失败）。
let onClose: ReturnType<typeof vi.fn<() => void>>;

beforeEach(() => {
  onClose = vi.fn();
  h.useQwitch.mockReturnValue({
    adapters: MOCK_ADAPTERS,
    refreshAccountQuota: vi.fn(),
    claimDailyBatch: vi.fn(),
    requestColdSwitch: vi.fn(),
    toggleAccountDisabled: vi.fn(),
    deleteAccount: vi.fn(),
    launchToolClient: vi.fn(),
    renameAccount: vi.fn(),
    recoverAccount: vi.fn(),
  });
  h.useLogs.mockReturnValue({ logs: [] });
  h.useFeedback.mockReturnValue({ batchProgress: null });
});

function renderDrawer() {
  return render(<AccountDrawer account={account} onClose={onClose} />);
}

describe("AccountDrawer 点外部关闭", () => {
  it("点抽屉外部触发 onClose", () => {
    renderDrawer();
    // 在 body 上挂一个外部节点并派发 mousedown，模拟点击工具栏/画布
    const outside = document.createElement("button");
    outside.textContent = "外部按钮";
    document.body.appendChild(outside);

    fireEvent.mouseDown(outside);
    expect(onClose).toHaveBeenCalledTimes(1);

    outside.remove();
  });

  it("点抽屉内部不触发 onClose", () => {
    renderDrawer();
    const drawer = screen.getByRole("dialog");
    fireEvent.mouseDown(drawer);
    expect(onClose).not.toHaveBeenCalled();
  });

  it("抽屉内部按钮的点击不触发 onClose", () => {
    renderDrawer();
    const drawer = screen.getByRole("dialog");
    const button = drawer.querySelector("button");
    expect(button).not.toBeNull();
    fireEvent.mouseDown(button!);
    expect(onClose).not.toHaveBeenCalled();
  });

  it("上层有 alertdialog 时点外部不触发 onClose", () => {
    renderDrawer();
    const overlay = document.createElement("div");
    overlay.setAttribute("role", "alertdialog");
    overlay.setAttribute("data-test-overlay", "true");
    document.body.appendChild(overlay);

    fireEvent.mouseDown(document.body);
    expect(onClose).not.toHaveBeenCalled();
  });

  it("上层有模态 dialog 时点外部不触发 onClose", () => {
    renderDrawer();
    const overlay = document.createElement("div");
    overlay.setAttribute("role", "dialog");
    overlay.setAttribute("aria-modal", "true");
    overlay.setAttribute("data-test-overlay", "true");
    document.body.appendChild(overlay);

    fireEvent.mouseDown(document.body);
    expect(onClose).not.toHaveBeenCalled();
  });

  it("上层弹窗关闭后点外部恢复触发 onClose", () => {
    renderDrawer();
    const overlay = document.createElement("div");
    overlay.setAttribute("role", "alertdialog");
    overlay.setAttribute("data-test-overlay", "true");
    document.body.appendChild(overlay);

    fireEvent.mouseDown(document.body);
    expect(onClose).not.toHaveBeenCalled();

    overlay.remove();
    fireEvent.mouseDown(document.body);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("双击另一张卡片：不触发关闭，原地切换详情内容", async () => {
    const second = { ...account, id: "acc-drawer-2", label: "第二个账号" };
    const localClose = vi.fn();
    function Harness() {
      const [current, setCurrent] = useState<AccountSummary | null>(account);
      return (
        <>
          <button
            type="button"
            data-account-card
            onDoubleClick={() => setCurrent(second)}
          >
            另一张卡片
          </button>
          <AccountDrawer
            account={current}
            onClose={() => {
              localClose();
              setCurrent(null);
            }}
          />
        </>
      );
    }
    render(<Harness />);

    const card = screen.getByText("另一张卡片");
    // 真实双击序列：两次 mousedown + dblclick，全部落在卡片上
    fireEvent.mouseDown(card);
    fireEvent.mouseDown(card);
    fireEvent.doubleClick(card);

    // 关键：没有走 onClose，抽屉不会经历「关闭→重开」的闪烁
    expect(localClose).not.toHaveBeenCalled();
    expect(screen.getByRole("dialog")).toBeTruthy();
    expect(screen.getByText("第二个账号")).toBeTruthy();
  });

  it("单击账号卡片：延迟窗口过后仍会关闭", async () => {
    vi.useFakeTimers();
    try {
      renderDrawer();
      const card = document.createElement("button");
      card.setAttribute("data-account-card", "");
      document.body.appendChild(card);

      fireEvent.mouseDown(card);
      // 延迟窗口内不关，给 dblclick 机会
      expect(onClose).not.toHaveBeenCalled();
      vi.advanceTimersByTime(300);
      expect(onClose).toHaveBeenCalledTimes(1);

      card.remove();
    } finally {
      vi.useRealTimers();
    }
  });

  it("单击账号卡片后 260ms 内点面板内部：取消延迟关闭", () => {
    vi.useFakeTimers();
    try {
      renderDrawer();
      const card = document.createElement("button");
      card.setAttribute("data-account-card", "");
      document.body.appendChild(card);

      fireEvent.mouseDown(card);
      const drawer = screen.getByRole("dialog");
      fireEvent.mouseDown(drawer);
      vi.advanceTimersByTime(300);
      expect(onClose).not.toHaveBeenCalled();

      card.remove();
    } finally {
      vi.useRealTimers();
    }
  });
});
