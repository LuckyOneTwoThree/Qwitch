import { useCallback, useEffect, useRef } from "react";
import { t } from "../../i18n";
import type { ToastTone } from "../../types/qwitch";
import type { PendingModelWrite } from "../usePoolPrototypeStore.modelPlan";

/** 勾选模型的合并窗口：窗口内同一 (agent, tool) 只下发一次写命令 */
const MODEL_WRITE_DEBOUNCE_MS = 250;
/** 写命令失败后的自动重试间隔与次数上限，避免瞬时 IPC 失败直接丢掉用户勾选 */
const MODEL_WRITE_RETRY_MS = 1000;
const MAX_MODEL_WRITE_RETRIES = 3;

export function useModelWriteQueue({
  syncWorkspaceCommand,
  notify,
  pendingModelWritesRef,
  refreshWorkspace,
}: {
  syncWorkspaceCommand: (
    command: string,
    args?: Record<string, unknown>,
    opts?: { onBeforeApply?: () => void; shouldApply?: () => boolean; silentOnError?: boolean }
  ) => Promise<boolean>;
  notify: (msg: string, tone?: ToastTone) => void;
  pendingModelWritesRef: React.MutableRefObject<Map<string, PendingModelWrite>>;
  refreshWorkspace: () => Promise<boolean>;
}) {
  const modelWriteGenRef = useRef<Map<string, number>>(new Map());
  const modelFlushPromiseRef = useRef<Promise<void>>(Promise.resolve());
  const modelWriteTimerRef = useRef<number | null>(null);
  const modelWriteRetryCountRef = useRef<Map<string, number>>(new Map());

  /**
   * 合并同一 (agent, tool) 的高频模型勾选。
   *
   * 单次写库 + 写 Agent 配置 + 回读快照约 200ms；连点 5 个模型会串成秒级。
   * 这里以 250ms 为窗口只下发最终列表一次，乐观更新已在前端即时生效。
   */
  const flushModelWrites = useCallback((): Promise<void> => {
    if (modelWriteTimerRef.current !== null) {
      window.clearTimeout(modelWriteTimerRef.current);
      modelWriteTimerRef.current = null;
    }
    if (pendingModelWritesRef.current.size === 0) {
      return modelFlushPromiseRef.current;
    }
    const entries = Array.from(pendingModelWritesRef.current.entries()).map(([key, write]) => ({
      key,
      write,
      gen: modelWriteGenRef.current.get(key) ?? 0,
    }));
    const nextRun = modelFlushPromiseRef.current.then(async () => {
      for (const { key, write, gen } of entries) {
        if ((modelWriteGenRef.current.get(key) ?? 0) !== gen) continue;
        if (pendingModelWritesRef.current.get(key) !== write) continue;
        // 写入在确认成功前一直留在 pending：失败时 refreshWorkspace 回流的新快照
        // 会通过 reapplyPendingModelWrites 重放它，乐观勾选不会被静默回退。
        // 成功时在应用快照前先摘掉已落地的 key，避免旧快照重放已完成的写入。
        let ok = false;
        let landed = false;
        const onBeforeApply = () => {
          if ((modelWriteGenRef.current.get(key) ?? 0) !== gen) return;
          if (pendingModelWritesRef.current.get(key) !== write) return;
          pendingModelWritesRef.current.delete(key);
          modelWriteRetryCountRef.current.delete(key);
          landed = true;
        };
        const prevRetries = modelWriteRetryCountRef.current.get(key) ?? 0;
        const silentOnError = prevRetries > 0;
        try {
          ok =
            write.kind === "plan" && write.poolId
              ? await syncWorkspaceCommand(
                  "set_plan_tool_models_cmd",
                  {
                    poolId: write.poolId,
                    toolId: write.toolId,
                    modelIds: write.modelIds,
                    enableListed: write.enableListed ?? true,
                  },
                  { onBeforeApply, silentOnError }
                )
              : await syncWorkspaceCommand(
                  "set_agent_tool_models_cmd",
                  {
                    agentId: write.agentId,
                    toolId: write.toolId,
                    modelIds: write.modelIds,
                    defaultModelKey: write.defaultModelKey,
                    enableListed: write.enableListed ?? false,
                  },
                  { onBeforeApply, silentOnError }
                );
        } catch (err) {
          console.error("[Qwitch] model write command failed:", err);
        }
        if ((modelWriteGenRef.current.get(key) ?? 0) !== gen) continue;
        if (ok) {
          if (!landed) {
            // 非 Tauri 预览路径不会触发 onBeforeApply，这里补摘除。
            if (pendingModelWritesRef.current.get(key) !== write) continue;
            pendingModelWritesRef.current.delete(key);
            modelWriteRetryCountRef.current.delete(key);
          }
          if (!write.silent) {
            notify(write.message, "success");
          }
          if (
            pendingModelWritesRef.current.size === 0 &&
            modelWriteTimerRef.current !== null
          ) {
            window.clearTimeout(modelWriteTimerRef.current);
            modelWriteTimerRef.current = null;
          }
        } else {
          // 期间有更新的勾选覆盖了同一个 key：交给新写入自己的 flush 处理
          if (pendingModelWritesRef.current.get(key) !== write) continue;
          const retries = (modelWriteRetryCountRef.current.get(key) ?? 0) + 1;
          modelWriteRetryCountRef.current.set(key, retries);
          if (retries <= MAX_MODEL_WRITE_RETRIES) {
            if (modelWriteTimerRef.current === null) {
              modelWriteTimerRef.current = window.setTimeout(() => {
                modelWriteTimerRef.current = null;
                void flushModelWrites();
              }, MODEL_WRITE_RETRY_MS);
            }
          } else {
            pendingModelWritesRef.current.delete(key);
            modelWriteRetryCountRef.current.delete(key);
            notify(t("pool.toast.modelWriteFailed"), "error");
            void refreshWorkspace();
          }
        }
      }
    });
    modelFlushPromiseRef.current = nextRun.catch(() => {});
    return nextRun;
  }, [notify, pendingModelWritesRef, refreshWorkspace, syncWorkspaceCommand]);

  const queueModelWrite = useCallback(
    (write: PendingModelWrite) => {
      const key =
        write.kind === "plan" && write.poolId
          ? `plan:${write.poolId}:${write.toolId}`
          : `${write.agentId}:${write.toolId}`;
      pendingModelWritesRef.current.set(key, write);
      modelWriteRetryCountRef.current.delete(key);
      // 显式登记代际号键，确保 deletePool / clearPlanConfig 遍历 modelWriteGenRef.keys() 时
      // 也能作废已经弹出正在 in-flight 的写入。
      if (!modelWriteGenRef.current.has(key)) {
        modelWriteGenRef.current.set(key, 0);
      }
      if (modelWriteTimerRef.current !== null) {
        window.clearTimeout(modelWriteTimerRef.current);
      }
      modelWriteTimerRef.current = window.setTimeout(() => {
        modelWriteTimerRef.current = null;
        void flushModelWrites();
      }, MODEL_WRITE_DEBOUNCE_MS);
    },
    [flushModelWrites, pendingModelWritesRef]
  );

  // 清空全部尚未落盘的模型写入并作废它们的代际号。
  // 注意：pending 写入统一是 plan 维度（键为 `plan:<poolId>:<toolId>`，见 queueModelWrite），
  // 不存在按 agent 取消的语义——解绑/改绑/清空 Agent 接线都不会改方案模型列表，无需取消。
  const cancelPendingModelWrites = useCallback(() => {
    const allKeys = new Set([
      ...pendingModelWritesRef.current.keys(),
      ...modelWriteGenRef.current.keys(),
    ]);
    for (const key of allKeys) {
      modelWriteGenRef.current.set(key, (modelWriteGenRef.current.get(key) ?? 0) + 1);
    }
    pendingModelWritesRef.current.clear();
    modelWriteRetryCountRef.current.clear();
    if (modelWriteTimerRef.current !== null) {
      window.clearTimeout(modelWriteTimerRef.current);
      modelWriteTimerRef.current = null;
    }
  }, [pendingModelWritesRef]);

  /** 作废指定前缀（如 `plan:<poolId>:`）下尚未落盘与在途的模型写入。 */
  const cancelPendingModelWritesForPrefix = useCallback(
    (prefix: string) => {
      for (const key of Array.from(pendingModelWritesRef.current.keys())) {
        if (key.startsWith(prefix)) {
          pendingModelWritesRef.current.delete(key);
        }
      }
      for (const key of Array.from(modelWriteGenRef.current.keys())) {
        if (key.startsWith(prefix)) {
          modelWriteGenRef.current.set(key, (modelWriteGenRef.current.get(key) ?? 0) + 1);
        }
      }
      for (const key of Array.from(modelWriteRetryCountRef.current.keys())) {
        if (key.startsWith(prefix)) {
          modelWriteRetryCountRef.current.delete(key);
        }
      }
      if (pendingModelWritesRef.current.size === 0 && modelWriteTimerRef.current !== null) {
        window.clearTimeout(modelWriteTimerRef.current);
        modelWriteTimerRef.current = null;
      }
    },
    [pendingModelWritesRef]
  );

  /** 等待当前在途的模型写入链结束（吞掉错误，供删除/清空命令排队）。 */
  const waitForInflightFlush = useCallback((): Promise<void> => {
    const inflight = modelFlushPromiseRef.current;
    return inflight ? inflight.catch(() => undefined) : Promise.resolve();
  }, []);

  // 卸载前把未下发的勾选写回，避免「点了但没保存」
  useEffect(
    () => () => {
      void flushModelWrites();
    },
    [flushModelWrites]
  );

  return {
    flushModelWrites,
    queueModelWrite,
    cancelPendingModelWrites,
    cancelPendingModelWritesForPrefix,
    waitForInflightFlush,
  };
}
