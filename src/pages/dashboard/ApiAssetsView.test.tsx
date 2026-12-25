// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ApiProviderRecord } from "../../types/apiProvider";
import type { AccountSummary } from "../../types/qwitch";

const mockCtx = vi.hoisted(() => ({
  apiProviders: [] as ApiProviderRecord[],
  accounts: [] as AccountSummary[],
  testApiProvider: vi.fn(),
  showToast: vi.fn(),
}));

vi.mock("../../context/QwitchContext", () => ({
  useQwitch: () => ({
    apiProviders: mockCtx.apiProviders,
    accounts: mockCtx.accounts,
    toggleApiProvider: vi.fn(),
    deleteApiProvider: vi.fn(),
    testApiProvider: mockCtx.testApiProvider,
    addApiProviderKey: vi.fn(),
    updateApiProviderKey: vi.fn(),
    saveApiProviderModels: vi.fn(),
    toggleAccountDisabled: vi.fn(),
    deleteAccount: vi.fn(),
    saveApiProvider: vi.fn(),
  }),
  useFeedback: () => ({ showToast: mockCtx.showToast }),
  useToastActions: () => ({ showToast: mockCtx.showToast }),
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
  mockCtx.accounts = [];
  mockCtx.testApiProvider.mockReset();
  mockCtx.showToast.mockReset();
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

describe("ApiAssetsView 测试结果本地化", () => {
  const now = new Date().toISOString();
  const provider: ApiProviderRecord = {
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
  };

  it("无 Key 探测失败 toast 本地化后端 ERR 码", async () => {
    mockCtx.apiProviders = [provider];
    mockCtx.testApiProvider.mockResolvedValue({
      ok: false,
      latencyMs: 0,
      discoveredModels: [],
      modelCount: 0,
      error: "ERR_API_PROVIDER_KEY_REQUIRED_FOR_NEW_URL",
    });
    render(
      <ApiAssetsView
        selectedProviderId={provider.id}
        onSelectProvider={vi.fn()}
      />
    );

    fireEvent.click(screen.getByRole("button", { name: "测速与探测" }));

    await waitFor(() => expect(mockCtx.showToast).toHaveBeenCalled());
    const [message] = mockCtx.showToast.mock.calls[0];
    expect(message).toContain("已修改 Base URL 且未填写 Key");
    expect(message).not.toContain("ERR_");
  });

  it("单 Key 测试失败的行内 title 本地化后端 ERR 码", async () => {
    mockCtx.apiProviders = [provider];
    mockCtx.accounts = [
      {
        id: "acc-key-1",
        toolId: provider.id,
        label: "Key 1",
        uidMasked: "k1",
        status: "active",
        isActiveOnClient: false,
        updatedAt: now,
      },
    ];
    mockCtx.testApiProvider.mockResolvedValue({
      ok: false,
      latencyMs: 0,
      discoveredModels: [],
      modelCount: 0,
      error: "ERR_API_PROVIDER_KEY_REQUIRED_FOR_NEW_URL",
    });
    render(
      <ApiAssetsView
        selectedProviderId={provider.id}
        onSelectProvider={vi.fn()}
      />
    );

    fireEvent.click(screen.getByRole("button", { name: "测通" }));

    await waitFor(() => {
      expect(screen.getByTitle(/已修改 Base URL 且未填写 Key/)).toBeTruthy();
    });
    expect(document.body.textContent).not.toContain("ERR_");
  });
});
