import { useCallback, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { t } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import {
  resolveMemberTierShortLabel,
  splitScopedModelId,
} from "../../domain/poolDomain";
import {
  formatTimeHms,
  getAgentIncomingProtocol,
  getUpstreamModelProtocol,
  sortMembersInTier,
} from "./simulation";
import { safeRandomUuid } from "./helpers";
import type {
  AccountPool,
  AgentBinding,
  MemberTier,
  PoolMember,
  RoutingAttempt,
  RoutingTraceItem,
  RunPoolSimulationInput,
  RunPoolSimulationResult,
  WireProtocolKind,
} from "../../types/pool";
import type { ToastTone } from "../../types/qwitch";

export function usePoolSimulation({
  isTauriRuntime,
  notify,
  poolsRef,
  setTraces,
  setPools,
  setRawBindings,
  refreshWorkspace,
}: {
  isTauriRuntime: boolean;
  notify: (msg: string, tone?: ToastTone) => void;
  poolsRef: React.MutableRefObject<AccountPool[]>;
  setTraces: React.Dispatch<React.SetStateAction<RoutingTraceItem[]>>;
  setPools: React.Dispatch<React.SetStateAction<AccountPool[]>>;
  setRawBindings: React.Dispatch<React.SetStateAction<AgentBinding[]>>;
  refreshWorkspace: () => Promise<boolean>;
}) {
  const sessionAffinityRef = useRef<Record<string, string>>({});

  const runPoolSimulation = useCallback(
    async (input: RunPoolSimulationInput): Promise<RunPoolSimulationResult> => {
      const pools = poolsRef.current;
      const now = Date.now();
      const pool = pools.find((p) => p.id === input.poolId) ?? pools[0];
      const incomingProtocol = getAgentIncomingProtocol(input.agentId);
      if (!pool) {
        const emptyTrace: RoutingTraceItem = {
          id: `tr-${safeRandomUuid()}`,
          timestamp: formatTimeHms(new Date(now)),
          agentId: input.agentId,
          poolId: input.poolId,
          poolName: input.poolId,
          incomingProtocol,
          upstreamProtocol: "openai_chat",
          requestedModel: input.modelId || "deepseek-v4-pro",
          finalAccountLabel: t("pool.label.noMembers"),
          finalToolId: "custom_api_key",
          finalModel: "—",
          status: "failed",
          cacheAffinityHit: false,
          ttftMs: 0,
          totalTokens: 0,
          attempts: [],
        };
        return { trace: emptyTrace };
      }
      const requestedModel =
        input.modelId ||
        pool.modelPolicies.find((mp) => mp.enabled)?.modelId ||
        pool.members[0]?.supportedModels[0] ||
        "deepseek-v4-pro";

      const collectEligibleForModel = (
        targetModel: string,
        collectAttempts: RoutingAttempt[]
      ): PoolMember[] => {
        const tierBuckets: Record<MemberTier, PoolMember[]> = {
          t1_primary: [],
          t2_backup: [],
          t3_fallback: [],
        };
        const { toolId: scopedTid, modelId: bareTarget } = splitScopedModelId(targetModel);

        for (const m of pool.members) {
          if (scopedTid && m.toolId !== scopedTid) continue;
          if (
            !m.supportedModels.some(
              (id) => id === targetModel || splitScopedModelId(id).modelId === bareTarget
            )
          ) {
            continue;
          }
          if (!m.enabled) continue;
          if (m.toolId === "custom_api_key" && !pool.fallbackApiKeyEnabled) continue;
          if (m.accountStatus === "risk_paused" || m.accountStatus === "expired") continue;
          if (typeof m.cooldownUntilMs === "number" && m.cooldownUntilMs > now) continue;
          // 码道不参与切号流程，桌面端活跃不影响它被调度
          if (pool.skipActiveClientAccount && m.isActiveOnClient && m.toolId !== "codearts") {
            collectAttempts.push({
              accountLabel: m.label,
              toolId: m.toolId,
              model: targetModel,
              tier: m.tier,
              outcome: "skipped_active",
              latencyMs: 1,
              detail: t("pool.sim.skipActiveHint"),
            });
            continue;
          }
          tierBuckets[m.tier].push(m);
        }

        return [
          ...sortMembersInTier(tierBuckets.t1_primary, pool.strategy, pool.todayRequests),
          ...sortMembersInTier(tierBuckets.t2_backup, pool.strategy, pool.todayRequests),
          ...sortMembersInTier(tierBuckets.t3_fallback, pool.strategy, pool.todayRequests),
        ];
      };

      const attempts: RoutingAttempt[] = [];
      let effectiveModel = requestedModel;
      let eligible = collectEligibleForModel(effectiveModel, attempts);
      const policy = pool.modelPolicies.find((mp) => mp.modelId === requestedModel);
      let usedExplicitFallback = false;

      if (eligible.length === 0 && policy?.fallbackModelId) {
        const fbAttempts: RoutingAttempt[] = [];
        const fbEligible = collectEligibleForModel(policy.fallbackModelId, fbAttempts);
        if (fbEligible.length > 0) {
          usedExplicitFallback = true;
          effectiveModel = policy.fallbackModelId;
          eligible = fbEligible;
          attempts.push(...fbAttempts);
        }
      }

      const affKey = `${pool.id}::${effectiveModel}::${input.sessionKey ?? "default"}`;
      const stickyMemberId =
        pool.affinityMode !== "off" ? sessionAffinityRef.current[affKey] : undefined;
      let affinityMatched = false;

      if (stickyMemberId) {
        const stickyIdx = eligible.findIndex((m) => m.id === stickyMemberId);
        if (stickyIdx >= 0) {
          affinityMatched = true;
          if (stickyIdx > 0) {
            const [sticky] = eligible.splice(stickyIdx, 1);
            eligible.unshift(sticky);
          }
        }
      }

      let cooledMemberId: string | undefined;
      let finalMember: PoolMember | undefined;
      let status: RoutingTraceItem["status"] = "success";

      if (eligible.length === 0) {
        status = "failed";
        attempts.push({
          accountLabel: localizeBackendError(pool.name),
          toolId: "custom_api_key",
          model: requestedModel,
          outcome: "429_cooldown",
          latencyMs: 12,
          detail: policy?.fallbackModelId
            ? t("pool.sim.noFallback", {
                requested: requestedModel,
                fallback: policy.fallbackModelId,
              })
            : t("pool.sim.strictNoAccount", { model: requestedModel }),
        });
      } else if (input.failureMode === "429_first") {
        if (eligible.length >= 2) {
          const first = eligible[0];
          const second = eligible[1];
          cooledMemberId = first.id;
          finalMember = second;
          status = "failover_success";
          attempts.push({
            accountLabel: first.label,
            toolId: first.toolId,
            model: effectiveModel,
            tier: first.tier,
            outcome: "429_cooldown",
            latencyMs: 185,
            detail: t("pool.sim.first429", {
              tier: resolveMemberTierShortLabel(first.tier, t),
              secs: pool.cooldownSeconds,
            }),
          });
          attempts.push({
            accountLabel: second.label,
            toolId: second.toolId,
            model: effectiveModel,
            tier: second.tier,
            outcome: "ok",
            latencyMs: second.lastLatencyMs ?? null,
            detail: t("pool.sim.secondTookOver", {
              tier: resolveMemberTierShortLabel(second.tier, t),
              model: effectiveModel,
              channel:
                second.channel === "rust_native"
                  ? t("pool.sim.channel.rust")
                  : second.channel === "api_key"
                    ? t("pool.sim.channel.apiKey")
                    : t("pool.sim.channel.bridge"),
            }),
          });
        } else {
          const only = eligible[0];
          cooledMemberId = only.id;
          // 检查是否配置了显式降级模型
          if (!usedExplicitFallback && policy?.fallbackModelId) {
            const fbList = collectEligibleForModel(policy.fallbackModelId, []);
            if (fbList.length > 0) {
              const fbTarget = fbList[0];
              finalMember = fbTarget;
              effectiveModel = policy.fallbackModelId;
              status = "failover_success";
              attempts.push({
                accountLabel: only.label,
                toolId: only.toolId,
                model: requestedModel,
                tier: only.tier,
                outcome: "429_cooldown",
                latencyMs: 180,
                detail: t("pool.sim.fallbackSwitched", {
                  requested: requestedModel,
                  fallback: effectiveModel,
                }),
              });
              attempts.push({
                accountLabel: fbTarget.label,
                toolId: fbTarget.toolId,
                model: effectiveModel,
                tier: fbTarget.tier,
                outcome: "ok",
                latencyMs: fbTarget.lastLatencyMs ?? null,
                detail: t("pool.sim.fallbackSuccess", { model: effectiveModel }),
              });
            } else {
              status = "failed";
              attempts.push({
                accountLabel: only.label,
                toolId: only.toolId,
                model: requestedModel,
                tier: only.tier,
                outcome: "429_cooldown",
                latencyMs: 180,
                detail: t("pool.sim.fallbackAlsoUnavailable", { requested: requestedModel }),
              });
            }
          } else {
            status = "failed";
            attempts.push({
              accountLabel: only.label,
              toolId: only.toolId,
              model: requestedModel,
              tier: only.tier,
              outcome: "429_cooldown",
              latencyMs: 180,
              detail: t("pool.sim.strictRefused", { requested: requestedModel }),
            });
          }
        }
      } else if (input.failureMode === "401_refresh") {
        const first = eligible[0];
        finalMember = first;
        status = "failover_success";
        attempts.push({
          accountLabel: first.label,
          toolId: first.toolId,
          model: effectiveModel,
          tier: first.tier,
          outcome: "401_refreshed",
          latencyMs: 190,
          detail: t("pool.sim.refresh401"),
        });
        attempts.push({
          accountLabel: first.label,
          toolId: first.toolId,
          model: effectiveModel,
          tier: first.tier,
          outcome: "ok",
          latencyMs: first.lastLatencyMs ?? null,
          detail: t("pool.sim.retrySuccess", { model: effectiveModel }),
        });
      } else {
        const first = eligible[0];
        finalMember = first;
        status = usedExplicitFallback ? "failover_success" : "success";
        attempts.push({
          accountLabel: first.label,
          toolId: first.toolId,
          model: effectiveModel,
          tier: first.tier,
          outcome: "ok",
          latencyMs: first.lastLatencyMs ?? null,
          detail: usedExplicitFallback
            ? t("pool.sim.fallbackTookOver", { model: effectiveModel })
            : affinityMatched
              ? t("pool.sim.cacheAffinity", { label: first.label })
              : t("pool.sim.matched", {
                  tier: resolveMemberTierShortLabel(first.tier, t),
                  basis:
                    pool.strategy === "quota_first"
                      ? t("pool.sim.basis.quota")
                      : pool.strategy === "drain"
                        ? t("pool.sim.basis.drain")
                        : pool.strategy === "order"
                          ? t("pool.sim.basis.order")
                          : t("pool.sim.basis.rotation"),
                  model: effectiveModel,
                }),
        });
      }

      if (finalMember && pool.affinityMode !== "off") {
        sessionAffinityRef.current[
          `${pool.id}::${effectiveModel}::${input.sessionKey ?? "default"}`
        ] = finalMember.id;
      }

      const upstreamProtocol: WireProtocolKind = finalMember
        ? getUpstreamModelProtocol(finalMember.toolId, effectiveModel)
        : "openai_chat";

      const totalLatency = attempts.reduce((sum, a) => sum + (a.latencyMs ?? 0), 0);
      const tokenEstimate = Math.max(1200, input.prompt.trim().length * 38 + 2400);

      const newTrace: RoutingTraceItem = {
        id: `tr-${safeRandomUuid()}`,
        timestamp: formatTimeHms(new Date(now)),
        agentId: input.agentId,
        poolId: pool.id,
        poolName: localizeBackendError(pool.name),
        incomingProtocol,
        upstreamProtocol,
        requestedModel,
        finalAccountLabel: finalMember?.label ?? t("pool.label.noMembers"),
        finalToolId: finalMember?.toolId ?? "custom_api_key",
        finalModel: finalMember ? effectiveModel : "—",
        status,
        cacheAffinityHit: Boolean(finalMember) && affinityMatched && input.failureMode === "none",
        ttftMs: totalLatency,
        totalTokens: tokenEstimate,
        attempts,
      };

      const notifyForTrace = (trace: RoutingTraceItem) => {
        notify(
          trace.status === "failover_success"
            ? t("pool.toast.routeTestFailover", {
                label: trace.finalAccountLabel,
                model: trace.finalModel,
              })
            : trace.status === "success"
              ? t("pool.toast.routeTestSuccess", {
                  label: trace.finalAccountLabel,
                  model: trace.finalModel,
                  latency: trace.ttftMs,
                })
              : t("pool.toast.routeTestStrictFailed", { model: trace.requestedModel }),
          trace.status === "failed"
            ? "error"
            : trace.status === "failover_success"
              ? "warning"
              : "success"
        );
      };

      // 浏览器 Mock 模式没有后端，保留本地推演作为唯一数据源。
      if (!isTauriRuntime) {
        setTraces((prev) => [newTrace, ...prev]);
        setPools((prev) =>
          prev.map((p) => {
            if (p.id !== pool.id) return p;
            return {
              ...p,
              todayRequests: p.todayRequests + 1,
              todayFailovers:
                status === "failover_success" ? p.todayFailovers + 1 : p.todayFailovers,
              members: p.members.map((m) =>
                cooledMemberId && m.id === cooledMemberId
                  ? { ...m, cooldownUntilMs: now + p.cooldownSeconds * 1000 }
                  : m
              ),
            };
          })
        );
        setRawBindings((prev) =>
          prev.map((b) =>
            b.agentId === input.agentId ? { ...b, lastHitAt: t("pool.label.justNow") } : b
          )
        );
        notifyForTrace(newTrace);
        return {
          trace: newTrace,
          cooledMemberId,
        };
      }

      // 真机（Tauri）下后端 `run_simulation` 与真实路由共用同一套候选筛选、
      // 运行时冷却、disabled 状态与桌面端活跃探测，必须以后端返回为唯一真源；
      // 本地推演只用于浏览器 Mock，且仅在后端命令失败时作为兜底展示。
      try {
        const res = await invoke<RunPoolSimulationResult>("run_pool_simulation_cmd", {
          input: {
            agentId: input.agentId,
            poolId: input.poolId,
            modelId: input.modelId,
            prompt: input.prompt,
            failureMode: input.failureMode,
            sessionKey: input.sessionKey ?? null,
          },
        });
        notifyForTrace(res.trace);
        void refreshWorkspace();
        return res;
      } catch (err) {
        notify(
          t("pool.toast.simulationPersistFailed", {
            err: localizeBackendError(err instanceof Error ? err.message : String(err)),
          }),
          "error"
        );
        void refreshWorkspace();
        return {
          trace: newTrace,
          cooledMemberId,
        };
      }
    },
    [isTauriRuntime, notify, poolsRef, refreshWorkspace, setPools, setRawBindings, setTraces]
  );

  return { runPoolSimulation };
}
