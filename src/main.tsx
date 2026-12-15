import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { ErrorBoundary } from "./components/ui/ErrorBoundary";
import { getMockPlugins } from "./data/mockStoreLoader";
import { loadPluginCatalog } from "./domain/pluginCatalog";
import { ensureLocaleLoaded, getResolvedLocale } from "./i18n";
import "./index.css";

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

// 插件目录是名称/图标/品牌色/排序的单一真相源：首帧渲染前先拉取一次，
// 避免组件先按空目录渲染后不再重算。浏览器预览使用 DEV 夹具。
async function bootstrap() {
  const isTauriRuntime = "__TAURI_INTERNALS__" in window;
  await loadPluginCatalog(isTauriRuntime ? undefined : getMockPlugins());
  // 语言包按语种加载：当前语种到位后再渲染，避免首帧闪回简中。
  await ensureLocaleLoaded(getResolvedLocale());
  ReactDOM.createRoot(document.getElementById("root")!).render(
    <React.StrictMode>
      <ErrorBoundary>
        <App />
      </ErrorBoundary>
    </React.StrictMode>
  );
}

void bootstrap();
