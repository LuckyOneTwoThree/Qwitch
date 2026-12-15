import fs from "node:fs";
import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

const host = process.env.TAURI_DEV_HOST;
const pkg = JSON.parse(
  fs.readFileSync(new URL("./package.json", import.meta.url), "utf8")
) as { version: string };

export default defineConfig(async () => ({
  plugins: [react(), tailwindcss()],
  define: {
    __APP_VERSION__: JSON.stringify(pkg.version),
  },
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    // 显式绑定 127.0.0.1。`host: false` 等价于 `localhost`，而 Node 在 Windows 上
    // 会按解析结果只监听一个地址族——实测只绑到 [::1]:1420，`127.0.0.1:1420`
    // 直接不可达，任何按 IPv4 探测 dev server 的工具（脚本、健康检查、部分 WebView
    // 回退路径）都会失败。真机/局域网调试仍通过 TAURI_DEV_HOST 覆盖。
    host: host || "127.0.0.1",
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: 1421,
        }
      : undefined,
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
  build: {
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (id.includes("node_modules")) {
            // GSAP 单独成块：它体积不小且只被动效模块使用，
            // 与 React 运行时分开便于浏览器缓存复用。
            if (id.includes("/gsap/") || id.includes("@gsap/")) {
              return "gsap-vendor";
            }
            // 注意：必须精确匹配包路径，否则 "@gsap/react" 会因为含
            // "react" 子串被误分到 react-vendor，形成 vendor ↔ react-vendor
            // 的循环 chunk（Rollup 会告警且影响缓存命中率）。
            if (
              /node_modules\/(react|react-dom|scheduler)\//.test(id)
            ) {
              return "react-vendor";
            }
            if (id.includes("lucide")) {
              return "lucide-vendor";
            }
            return "vendor";
          }
        },
      },
    },
  },
  test: {
    // 显式限定测试范围：不依赖默认 glob（默认会扫描整个工作目录，
    // 曾导致未跟踪的同名副本 qwitch/src 被一并执行，测试数虚高约一倍）
    include: ["src/**/*.test.{ts,tsx}"],
    exclude: ["**/node_modules/**", "**/dist/**", "**/src-tauri/**"],
    // 组件测试通过文件级 `// @vitest-environment jsdom` 声明环境，
    // 默认保持 node，避免纯函数测试承担 jsdom 启动开销
    environment: "node",
    // 词典按语种动态加载（首屏只带当前语种）：单测里 t() 要能同步拿到任意语种，
    // 由该 setup 在每个测试文件启动前把三份词典预加载进缓存
    setupFiles: ["src/i18n/testSetup.ts"],
    restoreMocks: true,
  },
}));
