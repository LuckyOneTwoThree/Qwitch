import { t } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import type { ToastTone } from "../../types/qwitch";
import type { PoolWorkspaceState, RefreshUpstreamModelsResult } from "./types";

/**
 * 统计探测范围内候选账号的模型目录去重总数。
 *
 * 探测结果里的 live/client/cache/catalog 计数都是**账号数**（每条 item 对应一个账号），
 * 模型数要另算：取范围内各候选账号的 modelOptions（或 defaultModels）按「工具 + 模型」
 * 去重，避免「读到 3 个」被误解成只读到 3 个模型。
 */
export function countDistinctModelsInScope(
  workspace: PoolWorkspaceState,
  opts?: { accountId?: string; toolId?: string }
): number {
  const ids = new Set<string>();
  for (const c of workspace.candidates ?? []) {
    if (opts?.accountId && c.accountId !== opts.accountId) continue;
    if (opts?.toolId && c.toolId !== opts.toolId) continue;
    const options = c.modelOptions ?? [];
    if (options.length > 0) {
      for (const m of options) ids.add(`${c.toolId}:${m.id}`);
    } else {
      for (const m of c.defaultModels ?? []) ids.add(`${c.toolId}:${m}`);
    }
  }
  return ids.size;
}

/**
 * 把探测结果翻译成一句**如实**的话。
 *
 * 历史实现无论探测成功与否都弹「已完成全部上游账号真实模型目录探测」
 * 的绿色成功提示——回退到静态目录也会被说成「真实模型目录」，
 * 用户据此以为目录已与上游对齐，实际上拿到的是本地兜底表。
 */
export function describeProbeResult(
  result: RefreshUpstreamModelsResult,
  opts?: { accountId?: string; toolId?: string }
): string {
  const scope = opts?.accountId
    ? t("pool.probe.scopeAccount")
    : opts?.toolId
      ? t("pool.probe.scopeTool")
      : t("pool.probe.scopeAll");
  const { probedCount, failedCount, items } = result;
  if (probedCount === 0) {
    // 区分「确实有账号但缺少凭据」与「筛选条件下没有可探测的账号」，
    // 否则传错筛选参数或该工具下没有账号时也会误报成「缺少凭据」。
    if (result.noCredentialCount > 0) {
      return t("pool.probe.noCredentials", { scope });
    }
    return t("pool.probe.noTargets", { scope });
  }

  // 按真实来源分档，避免把「本机客户端目录」说成「实时探测」
  const liveCount = items.filter((i) => i.source === "live").length;
  const clientCount = items.filter((i) => i.source === "client").length;
  const cacheCount = items.filter((i) => i.source === "cache").length;
  const catalogCount = items.filter((i) => i.source === "catalog").length;
  const parts: string[] = [];
  if (liveCount > 0) parts.push(t("pool.probe.live", { count: liveCount }));
  if (clientCount > 0) parts.push(t("pool.probe.client", { count: clientCount }));
  if (cacheCount > 0) parts.push(t("pool.probe.cache", { count: cacheCount }));
  if (catalogCount > 0) parts.push(t("pool.probe.catalog", { count: catalogCount }));
  if (failedCount > 0) parts.push(t("pool.probe.failed", { count: failedCount }));
  // 全部探测都失败时，工作区里剩下的只是静态兜底目录；此时报「共 N 个模型」
  // 会被误解成探测成功，只在至少有一类结果命中时才展示模型总数。
  const hasAnySuccess =
    liveCount > 0 || clientCount > 0 || cacheCount > 0 || catalogCount > 0;
  const modelTotal = hasAnySuccess ? countDistinctModelsInScope(result.workspace, opts) : 0;
  if (modelTotal > 0) parts.push(t("pool.probe.modelTotal", { count: modelTotal }));

  const reasons = items
    .filter((i) => i.error)
    .slice(0, 3)
    .map((i) =>
      t("pool.probe.reason", { tool: i.toolId, error: localizeBackendError(i.error ?? "") })
    );
  const detail =
    reasons.length > 0
      ? t("pool.probe.detail", {
          details: reasons.join(t("pool.probe.reasonSep")),
        })
      : "";
  return t("pool.probe.summary", {
    scope,
    parts: parts.join(t("pool.probe.listSep")),
    detail,
  });
}

/** 探测结果的提示色调：全部成功才给绿色，部分回退/失败一律降级。 */
export function probeTone(result: RefreshUpstreamModelsResult): ToastTone {
  if (result.probedCount === 0) return "warning";
  if (result.failedCount === result.probedCount) return "error";
  const authoritative = result.items.filter(
    (i) => i.source === "live" || i.source === "client"
  ).length;
  if (authoritative === result.probedCount) return "success";
  return "warning";
}
