// @vitest-environment jsdom
import { render, screen } from "@testing-library/react";
import { useRef } from "react";
import { describe, expect, it } from "vitest";
import { useSlidingIndicator } from "./useSlidingIndicator";

function DemoTabs({
  show,
  active,
  depKey,
}: {
  show: boolean;
  active: string;
  depKey?: string;
}) {
  const ref = useRef<HTMLDivElement | null>(null);
  const indicator = useSlidingIndicator(ref, active, depKey);

  if (!show) return <div data-testid="empty" />;
  return (
    <div ref={ref} data-testid="tabs" data-ready={String(indicator.ready)}>
      <button type="button" data-tab-key="a" aria-selected={active === "a"}>
        Tab A
      </button>
      <button type="button" data-tab-key="b" aria-selected={active === "b"}>
        Tab B
      </button>
    </div>
  );
}

describe("useSlidingIndicator", () => {
  it("measures when container conditionally mounts after initial null ref", () => {
    const originalOffsetWidth = Object.getOwnPropertyDescriptor(
      HTMLElement.prototype,
      "offsetWidth"
    );
    const originalOffsetLeft = Object.getOwnPropertyDescriptor(
      HTMLElement.prototype,
      "offsetLeft"
    );
    Object.defineProperty(HTMLElement.prototype, "offsetWidth", {
      configurable: true,
      get() {
        return 80;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "offsetLeft", {
      configurable: true,
      get() {
        return 12;
      },
    });

    try {
      const { rerender } = render(<DemoTabs show={false} active="a" />);
      expect(screen.getByTestId("empty")).toBeTruthy();

      // 容器从 null 条件挂载且 activeKey 保持 "a" 不变，仍应完成测量并 ready=true
      rerender(<DemoTabs show={true} active="a" />);
      expect(screen.getByTestId("tabs").getAttribute("data-ready")).toBe("true");
    } finally {
      if (originalOffsetWidth) {
        Object.defineProperty(HTMLElement.prototype, "offsetWidth", originalOffsetWidth);
      }
      if (originalOffsetLeft) {
        Object.defineProperty(HTMLElement.prototype, "offsetLeft", originalOffsetLeft);
      }
    }
  });
});
