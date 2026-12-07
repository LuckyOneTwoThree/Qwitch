/**
 * 批次进度摘要的多语渲染与结构化终态判定。
 *
 * 后端 `BatchProgressEvent.summary` 是语言无关的 kind + 计数（见 scheduler::BatchSummary），
 * 前端按词典渲染摘要行；`summaryText`（中文成品串）仅作为旧后端 / mock 的回退。
 * 终态归类同样优先采信结构化计数——中文正则反推（batchOutcome.ts）只服务缺 summary
 * 的历史载荷。
 */
import { t, type MessageKey } from "../i18n";
import type { BatchProgressState, BatchSummary } from "../types/qwitch";
import type { BatchOutcomeKind } from "./batchOutcome";

const n = (v: number | undefined) => v ?? 0;

/** 按结构化 summary 渲染当前语种摘要行；kind 未登记返回 null（调用方回退 summaryText）。 */
export function renderBatchSummary(s: BatchSummary): string | null {
  switch (s.kind) {
    case "initializing":
      return t("batch.initQueue" as MessageKey);
    case "switch_cooldown":
      return t("batch.switchCooldown" as MessageKey);
    case "cold_switch_prep":
      return t("batch.preparingColdSwitch" as MessageKey);
    case "switching":
      return t("batch.switching" as MessageKey, { label: s.label ?? "" });
    case "restoring":
      return t("batch.restoring" as MessageKey);
    case "claim_done":
    case "cold_switch_claim_done": {
      let line = t("batch.summaryClaim" as MessageKey, {
        claimed: n(s.succeeded),
        skipped: n(s.skipped),
        failed: n(s.failed),
      });
      if (s.kind === "cold_switch_claim_done" && n(s.switchFailed) > 0) {
        line += t("batch.summaryTailSwitchFailed" as MessageKey, {
          count: n(s.switchFailed),
        });
      }
      if (n(s.breakerTools) > 0) {
        line += t("batch.summaryTailBreakerTools" as MessageKey, {
          count: n(s.breakerTools),
        });
      }
      if (n(s.deviceLimitSkipped) > 0) {
        line += t("batch.summaryTailDeviceLimit" as MessageKey, {
          count: n(s.deviceLimitSkipped),
        });
      }
      return line;
    }
    case "refresh_done": {
      let line = t("batch.summaryRefresh" as MessageKey, {
        success: n(s.succeeded),
        skipped: n(s.skipped),
        failed: n(s.failed),
      });
      if (n(s.breakerTools) > 0) {
        line += t("batch.summaryTailBreakerTools" as MessageKey, {
          count: n(s.breakerTools),
        });
      }
      return line;
    }
    default:
      return null;
  }
}

/** 从 BatchProgressState 渲染摘要：结构化优先，缺省回退中文成品串。 */
export function renderBatchProgressSummary(bp: BatchProgressState): string | null {
  return bp.summary ? renderBatchSummary(bp.summary) : null;
}

/** 结构化终态判定：与 BatchOutcome::classify 同口径（有失败即失败，无成功全跳过）。 */
export function batchSummaryOutcome(s: BatchSummary): BatchOutcomeKind {
  if (n(s.failed) > 0 || n(s.switchFailed) > 0) return "failure";
  if (n(s.succeeded) === 0 && n(s.skipped) > 0) return "all-skipped";
  return "success";
}
