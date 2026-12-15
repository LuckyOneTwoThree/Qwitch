// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import type { CompatibilityReport } from "../../types/plugin";
import { CompatibilityBadge } from "./CompatibilityBadge";

afterEach(cleanup);

const base: CompatibilityReport = {
  level: "compatible",
  transportMode: "passthrough",
  autoShapers: [],
  issues: [],
  probeStatus: "unverified",
};

describe("CompatibilityBadge", () => {
  it("无报告时不渲染", () => {
    const { container } = render(<CompatibilityBadge report={undefined} />);
    expect(container.firstChild).toBeNull();
  });

  it("兼容等级展示对应文案", () => {
    render(<CompatibilityBadge report={base} />);
    expect(screen.getByText(/兼容|Compatible/i)).toBeTruthy();
  });

  it("降级报告在 title 中列出按 code 本地化的问题", () => {
    render(
      <CompatibilityBadge
        report={{
          ...base,
          level: "degraded",
          issues: [
            {
              severity: "warning",
              code: "REASONING_SIGNATURE_STRIPPED",
              title: "思考签名被剥离",
              detail: "上游不接受该字段",
            },
          ],
        }}
      />
    );
    const badge = screen.getByText(/降级|Degraded/i);
    const title = badge.getAttribute("title") ?? "";
    // 文案走词典：不是后端原文，也不残留裸键/占位符。
    expect(title).not.toContain("思考签名被剥离");
    expect(title).toMatch(
      /思考签名无法跨协议透传|Reasoning signatures cannot cross protocols/
    );
    expect(title).not.toMatch(/compat\.issue\./);
  });

  it("带处置建议的 code 在 title 中追加本地化建议行", () => {
    render(
      <CompatibilityBadge
        report={{
          ...base,
          level: "degraded",
          issues: [
            {
              // 后端该 code 是 Warning（真实体验差距），不是 auto_shaped 整形项。
              severity: "warning",
              code: "BUFFERED_TEXT_STREAM",
              title: "跨协议文本未增量下发",
              detail: "该组合当前走整段缓冲。",
              suggestion: "开启网关增量流式。",
            },
          ],
        }}
      />
    );
    const badge = screen.getByText(/降级|Degraded/i);
    const title = badge.getAttribute("title") ?? "";
    expect(title).toContain("→");
    expect(title).not.toMatch(/[{}]/);
    expect(title).not.toContain("开启网关增量流式。");
  });

  it("未登记 code（外部插件自造）回落后端原文", () => {
    render(
      <CompatibilityBadge
        report={{
          ...base,
          level: "degraded",
          issues: [
            {
              severity: "warning",
              code: "THIRD_PARTY_CUSTOM_ISSUE",
              title: "第三方插件自造标题",
              detail: "第三方插件自造细节",
            },
          ],
        }}
      />
    );
    const badge = screen.getByText(/降级|Degraded/i);
    const title = badge.getAttribute("title") ?? "";
    expect(title).toContain("第三方插件自造标题");
    expect(title).toContain("第三方插件自造细节");
  });
});
