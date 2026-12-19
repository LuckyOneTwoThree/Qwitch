// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ApiProviderRecord } from "../../types/apiProvider";

const mockCtx = vi.hoisted(() => ({
  apiProviders: [] as ApiProviderRecord[],
}));

vi.mock("../../context/QwitchContext", () => ({
  useQwitch: () => ({
    apiProviders: mockCtx.apiProviders,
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
  }),
  useFeedback: () => ({ showToast: vi.fn() }),
  useToastActions: () => ({ showToast: vi.fn() }),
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
  mockCtx.apiProviders = [];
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

describe("ApiAssetsView 主从双栏目录", () => {
  it("展示厂商目录并默认聚焦首个厂商，点击目录项切换右侧详情", () => {
    const now = new Date().toISOString();
    mockCtx.apiProviders = [
      {
        id: "api_deepseek",
        name: "DeepSeek",
        baseUrl: "https://api.deepseek.com/v1",
        wireProtocol: "openai_chat",
        authScheme: "bearer",
        extraHeaders: {},
        manualModels: [{ id: "deepseek-chat" }],
        allowLanHttp: false,
        accentColor: "#4d6bfe",
        enabled: true,
        createdAt: now,
        updatedAt: now,
      },
      {
        id: "api_openrouter",
        name: "OpenRouter",
        baseUrl: "https://openrouter.ai/api/v1",
        wireProtocol: "openai_chat",
        authScheme: "bearer",
        extraHeaders: {},
        manualModels: [{ id: "openai/gpt-4o" }],
        allowLanHttp: false,
        accentColor: "#10b981",
        enabled: true,
        createdAt: now,
        updatedAt: now,
      },
    ];

    const onSelectProvider = vi.fn();
    const { rerender, props } = renderView({ onCreateTriggerConsumed: vi.fn() });
    rerender(<ApiAssetsView {...props} onSelectProvider={onSelectProvider} />);

    const dir = within(screen.getByRole("complementary", { name: "API 厂商目录" }));
    expect(dir.getByRole("button", { name: /DeepSeek/ })).toBeTruthy();
    const secondBtn = dir.getByRole("button", { name: /OpenRouter/ });
    expect(screen.getByRole("heading", { name: "DeepSeek" })).toBeTruthy();

    fireEvent.click(secondBtn);
    expect(onSelectProvider).toHaveBeenCalledWith("api_openrouter");

    rerender(
      <ApiAssetsView
        {...props}
        selectedProviderId="api_openrouter"
        onSelectProvider={onSelectProvider}
      />
    );
    expect(screen.getByRole("heading", { name: "OpenRouter" })).toBeTruthy();
    // ≤ 8 项时不展示冗余搜索框；超过 8 项时自动出现并支持过滤
    expect(screen.queryByLabelText("搜索 API 厂商")).toBeNull();

    for (let i = 1; i <= 7; i += 1) {
      mockCtx.apiProviders.push({
        id: `api_extra_${i}`,
        name: `Extra ${i}`,
        baseUrl: `https://extra${i}.example.com/v1`,
        wireProtocol: "openai_chat",
        authScheme: "bearer",
        extraHeaders: {},
        manualModels: [],
        allowLanHttp: false,
        accentColor: "#6366f1",
        enabled: true,
        createdAt: now,
        updatedAt: now,
      });
    }
    rerender(
      <ApiAssetsView
        {...props}
        selectedProviderId="api_openrouter"
        onSelectProvider={onSelectProvider}
      />
    );

    // 在左栏搜索过滤时，若当前选中厂商不在过滤结果内，右侧详情应同步切换到首个匹配项
    const searchInput = screen.getByLabelText("搜索 API 厂商");
    fireEvent.change(searchInput, { target: { value: "DeepSeek" } });
    expect(screen.getByRole("heading", { name: "DeepSeek" })).toBeTruthy();
  });
});
