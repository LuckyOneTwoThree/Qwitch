import { describe, expect, it } from "vitest";
import app from "./App.tsx?raw";

describe("托盘窗口入口", () => {
  // 托盘窗口（index.html?view=tray）与主窗口共用同一个入口 chunk。
  // 一旦把 Dashboard 静态引回来，托盘每次呼出都要解析整套主界面依赖图。
  it("Dashboard 只能按需加载，不得静态引入", () => {
    expect(app).toMatch(/import\(\s*"\.\/pages\/Dashboard"\s*\)/);
    expect(app).not.toMatch(/^import\s[^\n]*from\s+"\.\/pages\/Dashboard"/m);
  });
});
