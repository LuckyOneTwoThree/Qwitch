import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { ErrorBoundary } from "./components/ui/ErrorBoundary";
import { getMockPlugins } from "./data/mockStoreLoader";
import { loadPluginCatalog } from "./domain/pluginCatalog";
import {
  ensureLocaleLoaded,
  getResolvedLocale,
  isLocaleLoadFailed,
  retryLocaleLoad,
  subscribeLocale,
  t,
} from "./i18n";
import type { ResolvedLocale } from "./i18n";

import mainCssUrl from "./index.css?url";
import trayCssUrl from "./tray.css?url";
import capsuleCssUrl from "./capsule.css?url";

// 按窗口类型加载样式入口：托盘 / 胶囊窗口只加载各自依赖树的样式，
// 不再解析主窗口的完整样式表（见 src/tray.css、src/capsule.css）。
const view = new URLSearchParams(window.location.search).get("view");
const styleUrl =
  view === "tray" ? trayCssUrl : view === "capsule" ? capsuleCssUrl : mainCssUrl;

function loadStylesheet(href: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const link = document.createElement("link");
    link.rel = "stylesheet";
    link.href = href;
    link.onload = () => resolve();
    link.onerror = () => reject(new Error(`Failed to load stylesheet: ${href}`));
    document.head.appendChild(link);
  });
}

// ErrorBoundary 只能兜住 React 渲染期异常；异步任务、事件回调与原生 Promise
// 的未捕获异常此前完全静默，只在开发者控制台可见。这里统一兜底记录，
// 保证后台任务异常至少有一条带上下文的日志，而不是悄无声息地中断。
function installGlobalErrorHandlers() {
  window.addEventListener("unhandledrejection", (event) => {
    console.error("[Qwitch] unhandled promise rejection:", event.reason);
  });
  window.addEventListener("error", (event) => {
    console.error("[Qwitch] uncaught error:", event.error ?? event.message);
  });
}

installGlobalErrorHandlers();

function showStylesheetFallbackNotice() {
  if (document.getElementById("qwitch-stylesheet-fallback")) return;
  const notice = document.createElement("div");
  notice.id = "qwitch-stylesheet-fallback";
  notice.setAttribute("role", "alert");
  Object.assign(notice.style, {
    position: "fixed",
    top: "0",
    left: "0",
    right: "0",
    zIndex: "2147483647",
    padding: "10px 16px",
    background: "#fef3c7",
    color: "#78350f",
    borderBottom: "1px solid #f59e0b",
    font: "13px/1.5 system-ui, -apple-system, sans-serif",
    textAlign: "center",
  });
  notice.textContent = t("app.stylesheetLoadFailed");
  document.body.appendChild(notice);
}

function showLocaleFallbackNotice(locale: ResolvedLocale) {
  document.getElementById("qwitch-locale-fallback")?.remove();
  const notice = document.createElement("div");
  notice.id = "qwitch-locale-fallback";
  notice.setAttribute("role", "status");
  Object.assign(notice.style, {
    position: "fixed",
    bottom: "0",
    left: "0",
    right: "0",
    zIndex: "2147483647",
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    gap: "10px",
    padding: "8px 16px",
    background: "#fef3c7",
    color: "#78350f",
    borderTop: "1px solid #f59e0b",
    font: "13px/1.5 system-ui, -apple-system, sans-serif",
  });
  const text = document.createElement("span");
  text.textContent = t("app.localeLoadFailed");
  const retry = document.createElement("button");
  retry.type = "button";
  retry.textContent = t("app.localeLoadRetry");
  Object.assign(retry.style, {
    padding: "2px 10px",
    border: "1px solid #b45309",
    borderRadius: "6px",
    background: "transparent",
    color: "#78350f",
    font: "inherit",
    cursor: "pointer",
  });
  retry.addEventListener("click", () => {
    retry.disabled = true;
    void retryLocaleLoad(locale);
  });
  notice.append(text, retry);
  document.body.appendChild(notice);
}

function syncLocaleFallbackNotice() {
  const locale = getResolvedLocale();
  if (isLocaleLoadFailed(locale)) {
    showLocaleFallbackNotice(locale);
    return;
  }
  document.getElementById("qwitch-locale-fallback")?.remove();
}

subscribeLocale(syncLocaleFallbackNotice);

function showStartupFailureFallback(err: unknown) {
  const root = document.getElementById("root");
  if (!root) return;
  root.textContent = t("app.startupFailed", {
    err: err instanceof Error ? err.message : String(err),
  });
  Object.assign(root.style, {
    padding: "24px",
    font: "14px/1.6 system-ui, -apple-system, sans-serif",
  });
}

// 插件目录是名称/图标/品牌色/排序的单一真相源：首帧渲染前先拉取一次，
// 避免组件先按空目录渲染后不再重算。浏览器预览使用 DEV 夹具。
// 任何预加载失败都不能阻断 React 挂载：否则整窗白屏，用户连错误提示都看不到。
async function bootstrap() {
  const isTauriRuntime = "__TAURI_INTERNALS__" in window;
  let stylesheetFailed = false;
  try {
    await loadStylesheet(styleUrl);
  } catch (err) {
    stylesheetFailed = true;
    console.error("[Qwitch] stylesheet failed to load, continuing without styles:", err);
  }
  try {
    await loadPluginCatalog(isTauriRuntime ? undefined : getMockPlugins());
  } catch (err) {
    console.error("[Qwitch] plugin catalog failed to load, continuing with fallback:", err);
  }
  // 语言包按语种加载：当前语种到位后再渲染，避免首帧闪回简中。
  try {
    await ensureLocaleLoaded(getResolvedLocale());
  } catch (err) {
    console.error("[Qwitch] locale failed to load, continuing with fallback:", err);
  }
  syncLocaleFallbackNotice();
  const root = document.getElementById("root");
  if (!root) {
    console.error("[Qwitch] #root mount point not found");
    return;
  }
  if (stylesheetFailed) {
    showStylesheetFallbackNotice();
  }
  ReactDOM.createRoot(root).render(
    <React.StrictMode>
      <ErrorBoundary>
        <App />
      </ErrorBoundary>
    </React.StrictMode>
  );
}

void bootstrap().catch((err) => {
  console.error("[Qwitch] bootstrap failed:", err);
  showStartupFailureFallback(err);
});
