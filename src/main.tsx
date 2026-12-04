import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { ErrorBoundary } from "./components/ui/ErrorBoundary";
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

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <ErrorBoundary>
      <App />
    </ErrorBoundary>
  </React.StrictMode>
);
