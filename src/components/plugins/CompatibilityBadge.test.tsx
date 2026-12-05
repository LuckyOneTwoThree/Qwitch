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

  it("降级报告在 title 中列出问题", () => {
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
    expect(badge.getAttribute("title")).toContain("思考签名被剥离");
  });
});
