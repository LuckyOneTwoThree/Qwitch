// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../../context/QwitchContext", () => ({
  useQwitch: () => ({
    apiProviders: [],
    accounts: [],
    toggleApiProvider: vi.fn(),
    deleteApiProvider: vi.fn(),
    testApiProvider: vi.fn(),
    addApiProviderKey: vi.fn(),
    updateApiProviderKey: vi.fn(),
    saveApiProviderModels: vi.fn(),
    toggleAccountDisabled: vi.fn(),
    deleteAccount: vi.fn(),
    saveApiProvider: vi.fn(),
    showToast: vi.fn(),
  }),
}));

import { ApiAssetsView } from "./ApiAssetsView";

function renderView(over: {
  createTriggerSeq?: number;
  onCreateTriggerConsumed?: () => void;
} = {}) {
  const props = {
    selectedProviderId: null as string | null,
    onSelectProvider: vi.fn(),
    createTriggerSeq: 0,
    onCreateTriggerConsumed: vi.fn(),
    ...over,
  };
  const utils = render(<ApiAssetsView {...props} />);
  return { props, ...utils };
}

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
});

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe("ApiAssetsView 新建资产脉冲", () => {
  it("每次把 createTriggerSeq 从 0 抬到 1 都能再次打开新建弹窗", () => {
    const onCreateTriggerConsumed = vi.fn();
    const { rerender, props } = renderView({ onCreateTriggerConsumed });

    // 第一次点击「新建 API 资产」：父级把序号置 1
    rerender(<ApiAssetsView {...props} createTriggerSeq={1} />);
    expect(screen.getByText("添加 API 厂商资产")).toBeTruthy();
    expect(onCreateTriggerConsumed).toHaveBeenCalledTimes(1);

    // 弹窗关闭（用户取消）后父级归零
    rerender(<ApiAssetsView {...props} createTriggerSeq={0} />);

    // 第二次点击同样是 0 → 1，必须能再次触发（用「已消费序号」去重会在这里失效）
    rerender(<ApiAssetsView {...props} createTriggerSeq={1} />);
    expect(onCreateTriggerConsumed).toHaveBeenCalledTimes(2);
  });
});
