import { useCallback, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { t } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import { markSelfEvent, type SelfEventGuard } from "../eventRefreshGuard";
import type { AgentBinding, GatewayRuntimeState } from "../../types/pool";
import type { ToastTone } from "../../types/qwitch";
import type { PoolWorkspaceState } from "./types";

export function usePoolGateway({
  isTauriRuntime,
  notify,
  gatewayRef,
  setGateway,
  applyWorkspaceState,
  refreshWorkspace,
  syncWorkspaceCommand,
  rawBindingsRef,
  opSeqRef,
  appliedSeqRef,
  selfEventGuardRef,
}: {
  isTauriRuntime: boolean;
  notify: (msg: string, tone?: ToastTone) => void;
  gatewayRef: React.MutableRefObject<GatewayRuntimeState>;
  setGateway: React.Dispatch<React.SetStateAction<GatewayRuntimeState>>;
  applyWorkspaceState: (ws: PoolWorkspaceState) => void;
  refreshWorkspace: () => Promise<boolean>;
  syncWorkspaceCommand: (command: string, args?: Record<string, unknown>) => Promise<boolean>;
  rawBindingsRef: React.MutableRefObject<AgentBinding[]>;
  opSeqRef: React.MutableRefObject<number>;
  appliedSeqRef: React.MutableRefObject<number>;
  selfEventGuardRef: React.MutableRefObject<SelfEventGuard>;
}) {
  const gatewayBusyRef = useRef(false);
  const [gatewayBusy, setGatewayBusy] = useState(false);

  const toggleGateway = useCallback(async () => {
    if (gatewayBusyRef.current) return;
    gatewayBusyRef.current = true;
    setGatewayBusy(true);
    const wasRunning = gatewayRef.current.running;
    try {
      if (!isTauriRuntime) {
        setGateway((prev) => ({ ...prev, running: !prev.running }));
        notify(
          wasRunning
            ? t("pool.toast.previewGatewayStopped")
            : t("pool.toast.previewGatewayRunning"),
          "info"
        );
        return;
      }
      const seq = ++opSeqRef.current;
      const ws = await invoke<PoolWorkspaceState>("toggle_gateway_server");
      if (seq >= appliedSeqRef.current) {
        appliedSeqRef.current = seq;
        selfEventGuardRef.current = markSelfEvent(selfEventGuardRef.current, Date.now());
        applyWorkspaceState(ws);
      }
      if (ws.gateway.running) {
        notify(
          t("pool.toast.gatewayStarted", {
            host: ws.gateway.host,
            port: ws.gateway.port,
          }),
          "success"
        );
      } else {
        notify(t("pool.toast.gatewayStopped"), "warning");
      }
    } catch (err) {
      // 启动失败（如端口被占用）必须如实反馈，并回读真实运行态
      const message = localizeBackendError(err instanceof Error ? err.message : String(err));
      notify(
        t("pool.toast.gatewayToggleFailed", {
          action: wasRunning
            ? t("pool.toast.previewGatewayActionStop")
            : t("pool.toast.previewGatewayActionStart"),
          err: message,
        }),
        "error"
      );
      void refreshWorkspace();
    } finally {
      gatewayBusyRef.current = false;
      setGatewayBusy(false);
    }
  }, [
    applyWorkspaceState,
    gatewayRef,
    isTauriRuntime,
    notify,
    opSeqRef,
    appliedSeqRef,
    refreshWorkspace,
    selfEventGuardRef,
    setGateway,
  ]);

  const updateGatewayPort = useCallback(
    async (port: number) => {
      if (!Number.isFinite(port) || port < 1024 || port > 65535) {
        const message = t("pool.toast.portRange");
        notify(message, "error");
        return { ok: false, message };
      }
      if (!isTauriRuntime) {
        notify(t("pool.toast.portDesktopOnly"), "error");
        return { ok: false, message: t("pool.toast.portDesktopOnlyShort") };
      }
      try {
        const seq = ++opSeqRef.current;
        const ws = await invoke<PoolWorkspaceState>("update_gateway_port_cmd", { port });
        if (seq >= appliedSeqRef.current) {
          appliedSeqRef.current = seq;
          selfEventGuardRef.current = markSelfEvent(selfEventGuardRef.current, Date.now());
          applyWorkspaceState(ws);
        }
        const runningDesktopAgentNames = ws.agentBindings
          .filter((b) => b.requiresRestartOnGatewayChange === true && b.running)
          .map((b) => b.name);
        notify(t("pool.toast.portUpdated", { port }), "success");
        return { ok: true, runningDesktopAgentNames };
      } catch (err) {
        const message = localizeBackendError(err instanceof Error ? err.message : String(err));
        notify(t("pool.toast.portUpdateFailed", { err: message }), "error");
        return { ok: false, message };
      }
    },
    [
      applyWorkspaceState,
      appliedSeqRef,
      isTauriRuntime,
      notify,
      opSeqRef,
      selfEventGuardRef,
    ]
  );

  const checkGatewayPort = useCallback(
    async (port: number) => {
      if (!isTauriRuntime) {
        return { available: true, inUseBySelf: false, message: t("pool.toast.previewSkipCheck") };
      }
      try {
        const res = await invoke<{
          available: boolean;
          inUseBySelf: boolean;
          message: string;
        }>("check_gateway_port_available_cmd", { port });
        // 统一走中央错误链路：后端把端口占用/探测失败/自占用/可用都用 ERR_* 业务码返回，
        // 由 localizeBackendError 按当前语种渲染；不再维护一套平行文案。
        const localizedMessage = localizeBackendError(res.message);
        return { ...res, message: localizedMessage };
      } catch (err) {
        return {
          available: false,
          inUseBySelf: false,
          message: localizeBackendError(err instanceof Error ? err.message : String(err)),
        };
      }
    },
    [isTauriRuntime]
  );

  const restartRunningDesktopAgents = useCallback(async () => {
    if (!isTauriRuntime) {
      return { restarted: [], failed: [], count: 0 };
    }
    // 需要重启的桌面端由后端 DTO 标记，前端不再维护 Agent ID 白名单。
    const restarted: string[] = [];
    const failed: string[] = [];
    try {
      // 先刷新一次运行态，避免在设置页（无 6s 轮询）按陈旧 running 误判
      let bindings = rawBindingsRef.current;
      try {
        const seq = ++opSeqRef.current;
        const ws = await invoke<PoolWorkspaceState>("get_pool_workspace_state");
        if (seq >= appliedSeqRef.current) {
          appliedSeqRef.current = seq;
          applyWorkspaceState(ws);
        }
        bindings = ws.agentBindings;
      } catch {
        /* 刷新失败则沿用本地状态 */
      }
      const targets = bindings.filter(
        (b) => b.requiresRestartOnGatewayChange === true && b.running
      );
      if (targets.length === 0) {
        notify(t("pool.toast.noRunningAgents"), "info");
        return { restarted: [], failed: [], count: 0 };
      }
      for (const b of targets) {
        try {
          await invoke("restart_agent_client_cmd", { agentId: b.agentId });
          restarted.push(b.name);
        } catch (err) {
          failed.push(
            `${b.name}: ${localizeBackendError(err instanceof Error ? err.message : String(err))}`
          );
        }
      }
      if (failed.length > 0) {
        notify(
          t("pool.toast.restartSomeFailed", {
            restarted: restarted.length,
            failed: failed.length,
            names: failed.join(t("pool.probe.reasonSep")),
          }),
          "error"
        );
      } else {
        notify(t("pool.toast.restartedAgents", { count: restarted.length }), "success");
      }
      return { restarted, failed, count: targets.length };
    } catch (err) {
      notify(
        t("pool.toast.restartFailed", {
          err: localizeBackendError(err instanceof Error ? err.message : String(err)),
        }),
        "error"
      );
      return { restarted, failed, count: 0 };
    }
  }, [
    applyWorkspaceState,
    appliedSeqRef,
    isTauriRuntime,
    notify,
    opSeqRef,
    rawBindingsRef,
  ]);

  const toggleProxySimulation = useCallback(async () => {
    const next = !gatewayRef.current.globalProxyDetected;
    setGateway((curr) => ({ ...curr, globalProxyDetected: next }));
    const ok = await syncWorkspaceCommand("toggle_proxy_simulation_cmd");
    if (ok) {
      notify(
        next ? t("pool.toast.proxyWarningEnabled") : t("pool.toast.proxyWarningDisabled"),
        next ? "warning" : "success"
      );
    }
  }, [gatewayRef, notify, setGateway, syncWorkspaceCommand]);

  return {
    gatewayBusy,
    toggleGateway,
    updateGatewayPort,
    checkGatewayPort,
    restartRunningDesktopAgents,
    toggleProxySimulation,
  };
}
