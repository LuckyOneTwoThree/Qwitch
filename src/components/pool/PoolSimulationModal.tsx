import { useEffect, useId, useMemo, useRef, useState } from "react";
import {
  ArrowRight,
  CheckCircle2,
  Cpu,
  Flame,
  Play,
  RefreshCw,
  RotateCcw,
  ShieldAlert,
  Sparkles,
  X,
} from "lucide-react";
import { Modal } from "../ui/Modal";
import { useCooldownNowMs, usePoolPrototype } from "../../context/usePoolPrototypeStore";
import {
  MEMBER_TIER_META,
  WIRE_PROTOCOL_META,
  computePoolServingAccounts,
} from "../../data/mockPoolData";
import type {
  RoutingTraceItem,
  RunPoolSimulationInput,
  TargetAgentId,
} from "../../types/pool";
import { AgentBrandIcon, UpstreamMemberIcon } from "../AgentBrandIcon";
import { getAgentDisplayName } from "../../domain/toolRegistry";
import { useI18n, type MessageKey } from "../../i18n";

const PRESET_PROMPT_KEYS: MessageKey[] = [
  "sim.prompt.0",
  "sim.prompt.1",
  "sim.prompt.2",
];

export function PoolSimulationModal({
  open,
  defaultPoolId,
  defaultModelId,
  onClose,
  onOpenRoutingView,
}: {
  open: boolean;
  defaultPoolId?: string;
  defaultModelId?: string;
  onClose: () => void;
  onOpenRoutingView?: () => void;
}) {
  const { t, resolvedLocale } = useI18n();
  const titleId = useId();
  const nowMs = useCooldownNowMs();
  const { pools, agentBindings, gateway, runPoolSimulation } = usePoolPrototype();

  const [agentId, setAgentId] = useState<TargetAgentId>(
    () => agentBindings[0]?.agentId ?? "dsh"
  );
  const [poolId, setPoolId] = useState<string>(defaultPoolId || pools[0]?.id || "");
  const [modelId, setModelId] = useState<string>(defaultModelId || "");
  const [prompt, setPrompt] = useState<string>(t(PRESET_PROMPT_KEYS[0]));
  const [failureMode, setFailureMode] =
    useState<RunPoolSimulationInput["failureMode"]>("429_first");
  const [sessionSeq, setSessionSeq] = useState<number>(1);
  const [turnCount, setTurnCount] = useState<number>(0);
  const [runningStep, setRunningStep] = useState<number>(0);
  const [simulating, setSimulating] = useState<boolean>(false);
  const [resultTrace, setResultTrace] = useState<RoutingTraceItem | null>(null);

  const poolsRef = useRef(pools);
  poolsRef.current = pools;
  const simSeqRef = useRef(0);
  const aliveRef = useRef(true);
  useEffect(() => {
    aliveRef.current = true;
    return () => {
      aliveRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (!open) return;
    const pickedPoolId = defaultPoolId || poolsRef.current[0]?.id || "";
    const pickedPool = poolsRef.current.find((p) => p.id === pickedPoolId) ?? poolsRef.current[0];
    const pickedModel =
      defaultModelId ||
      pickedPool?.modelPolicies.find((mp) => mp.enabled)?.modelId ||
      pickedPool?.modelPolicies[0]?.modelId ||
      "";
    setPoolId(pickedPoolId);
    setModelId(pickedModel);
    setResultTrace(null);
    setRunningStep(0);
    setTurnCount(0);
    setSessionSeq((s) => s + 1);
  }, [open, defaultPoolId, defaultModelId]);

  useEffect(() => {
    if (!open) return;
    if (!agentBindings.some((b) => b.agentId === agentId) && agentBindings[0]) {
      setAgentId(agentBindings[0].agentId);
    }
  }, [open, agentBindings, agentId]);

  useEffect(() => {
    if (runningStep <= 0 || runningStep >= 5) return;
    const timer = window.setTimeout(() => {
      setRunningStep((s) => s + 1);
    }, 180);
    return () => window.clearTimeout(timer);
  }, [runningStep]);

  const activePool = useMemo(
    () => pools.find((p) => p.id === poolId) ?? pools[0],
    [pools, poolId]
  );
  const selectedAgent = agentBindings.find((b) => b.agentId === agentId);

  const availableModels = useMemo(() => {
    if (!activePool) return [];
    return activePool.modelPolicies.map((mp) => ({
      ...mp,
      serving: computePoolServingAccounts(activePool, mp.modelId, nowMs),
    }));
  }, [activePool, nowMs]);

  const effectiveModelId = useMemo(() => {
    if (availableModels.some((m) => m.modelId === modelId)) return modelId;
    return (
      availableModels.find((m) => m.enabled)?.modelId ??
      availableModels[0]?.modelId ??
      ""
    );
  }, [availableModels, modelId]);

  const handlePoolChange = (nextPoolId: string) => {
    setPoolId(nextPoolId);
    const nextPool = pools.find((p) => p.id === nextPoolId);
    if (nextPool) {
      const nextDefault =
        nextPool.modelPolicies.find((mp) => mp.enabled)?.modelId ??
        nextPool.modelPolicies[0]?.modelId ??
        "";
      setModelId(nextDefault);
    }
  };

  const executeSimulation = async (overrideFailureMode?: RunPoolSimulationInput["failureMode"]) => {
    if (simulating || !activePool || !effectiveModelId) return;
    const seq = ++simSeqRef.current;
    const modeToRun = overrideFailureMode ?? failureMode;
    // 先启动进度动画，再等后端权威结果（真机路径会走一次 IPC）
    setSimulating(true);
    setRunningStep(1);
    try {
      const res = await runPoolSimulation({
        agentId,
        poolId: activePool.id,
        modelId: effectiveModelId,
        prompt,
        failureMode: modeToRun,
        sessionKey: `sim-session-${sessionSeq}`,
      });
      if (!aliveRef.current || simSeqRef.current !== seq) return;
      setResultTrace(res.trace);
      setTurnCount((c) => c + 1);
    } finally {
      if (aliveRef.current && simSeqRef.current === seq) {
        setSimulating(false);
      }
    }
  };

  const pipelineSteps = [
    t("sim.step1"),
    t("sim.step2", { model: effectiveModelId || "—" }),
    t("sim.step3"),
    failureMode === "429_first"
      ? t("sim.step4Failover")
      : failureMode === "401_refresh"
        ? t("sim.step4Refresh")
        : t("sim.step4Direct"),
    t("sim.step5"),
  ];

  return (
    <Modal open={open} onClose={onClose} labelledBy={titleId} flush maxWidthClass="max-w-2xl">
      <div className="flex items-start justify-between gap-3 border-b border-zinc-200 px-5 py-4 dark:border-zinc-800">
        <div>
          <h2 id={titleId} className="text-base font-semibold text-zinc-900 dark:text-zinc-100">
            {t("sim.title")}
          </h2>
          <p className="mt-0.5 text-xs text-zinc-500 dark:text-zinc-400">
            {t("sim.subtitle", { host: gateway.host, port: gateway.port })}
          </p>
        </div>
        <button
          type="button"
          onClick={onClose}
          aria-label={t("sim.closeAria")}
          className="btn btn-icon btn-ghost"
        >
          <X className="h-4 w-4" aria-hidden="true" />
        </button>
      </div>

      <div className="min-h-0 flex-1 space-y-4 overflow-y-auto px-5 py-4">
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <div>
            <span className="mb-1.5 block text-xs font-medium text-zinc-700 dark:text-zinc-300">
              {t("sim.sourceAgent")}
            </span>
            <div className="grid grid-cols-2 gap-1.5" role="group" aria-label={t("sim.sourceAgentAria")}>
              {agentBindings.map((b) => {
                const active = agentId === b.agentId;
                return (
                  <button
                    key={b.agentId}
                    type="button"
                    aria-pressed={active}
                    onClick={() => setAgentId(b.agentId)}
                    className={`flex items-center gap-2 rounded-xl border px-2.5 py-2 text-left transition ${
                      active
                        ? "border-brand-500 bg-brand-50/70 ring-1 ring-brand-500/20 dark:border-brand-400/60 dark:bg-brand-500/10"
                        : "border-zinc-200 bg-white hover:bg-zinc-50 dark:border-zinc-800 dark:bg-zinc-900/60"
                    }`}
                  >
                    <AgentBrandIcon agentId={b.agentId} size="xs" />
                    <span className="truncate text-xs font-medium text-zinc-900 dark:text-zinc-100">
                      {getAgentDisplayName(b.agentId, b.name)}
                    </span>
                  </button>
                );
              })}
            </div>
          </div>

          <div className="space-y-2.5">
            <div>
              <label
                htmlFor="sim-pool-select"
                className="mb-1 block text-xs font-medium text-zinc-700 dark:text-zinc-300"
              >
                {t("sim.targetPool")}
              </label>
              <select
                id="sim-pool-select"
                value={poolId}
                onChange={(e) => handlePoolChange(e.target.value)}
                className="field-input w-full py-2"
              >
                {pools.map((p) => {
                  const stratLabel = t(`sim.strategyShort.${p.strategy}` as Parameters<typeof t>[0]);
                  return (
                    <option key={p.id} value={p.id}>
                      {resolvedLocale === "en"
                        ? `${p.name} (${stratLabel})`
                        : `${p.name}（${stratLabel}）`}
                    </option>
                  );
                })}
              </select>
            </div>

            {selectedAgent && (
              <div className="flex items-center justify-between rounded-lg bg-zinc-100/80 px-2.5 py-1.5 text-[11px] dark:bg-zinc-800/70">
                <span className="text-zinc-500 dark:text-zinc-400">{t("sim.ingressProtocol")}</span>
                <span className={`badge ${WIRE_PROTOCOL_META[selectedAgent.protocol]?.badgeClass ?? "bg-zinc-100 text-zinc-700 dark:bg-zinc-800 dark:text-zinc-300"}`}>
                  {WIRE_PROTOCOL_META[selectedAgent.protocol]?.label ?? selectedAgent.protocol}
                </span>
              </div>
            )}
          </div>
        </div>

        {/* 3. 首要选择项：目标模型 */}
        <div className="space-y-1.5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="flex items-center gap-1.5 text-xs font-medium text-zinc-700 dark:text-zinc-300">
              <Cpu className="h-3.5 w-3.5 text-brand-600 dark:text-brand-400" aria-hidden="true" />
              {t("sim.targetModel")}
            </span>
            <div className="flex items-center gap-2">
              <span className="font-mono text-[11px] text-zinc-500 dark:text-zinc-400">
                {t("sim.sessionTurns", { seq: sessionSeq, turns: turnCount })}
              </span>
              {resultTrace && (
                <button
                  type="button"
                  onClick={() => setSessionSeq((s) => s + 1)}
                  className="btn btn-xs btn-secondary gap-1"
                  title={t("sim.newSessionTitle")}
                >
                  <RotateCcw className="h-3 w-3" aria-hidden="true" />
                  {t("sim.newSessionBtn")}
                </button>
              )}
            </div>
          </div>
            <div className="flex flex-wrap gap-1.5">
              {availableModels.length === 0 ? (
                <div className="w-full rounded-xl border border-dashed border-zinc-300/80 bg-zinc-50/70 px-3 py-2.5 text-xs text-zinc-500 dark:border-zinc-700 dark:bg-zinc-900/50 dark:text-zinc-400">
                  {pools.length === 0 ? t("sim.noPools") : t("sim.noModels")}
                </div>
              ) : (
                availableModels.map((item) => {
                  const active = effectiveModelId === item.modelId;
                  return (
                    <button
                      key={item.modelId}
                      type="button"
                      onClick={() => setModelId(item.modelId)}
                      aria-pressed={active}
                      className={`flex items-center gap-1.5 rounded-xl border px-2.5 py-1.5 text-left font-mono text-[11px] transition ${
                        active
                          ? "border-brand-500 bg-brand-500/12 font-semibold text-brand-900 dark:border-brand-400/60 dark:text-brand-100"
                          : "border-zinc-200 bg-white text-zinc-700 hover:bg-zinc-50 dark:border-zinc-800 dark:bg-zinc-900/60 dark:text-zinc-300"
                      }`}
                    >
                      <span>{item.modelId}</span>
                      <span className="rounded bg-zinc-100 px-1 py-0.5 font-sans text-[11px] text-zinc-500 dark:bg-zinc-800 dark:text-zinc-400">
                        {t("sim.servingCount", {
                          healthy: item.serving.healthy,
                          total: item.serving.total,
                          summary: item.serving.tierSummary,
                        })}
                      </span>
                    </button>
                  );
                })
              )}
            </div>
          </div>

          {/* Prompt & 故障注入 */}
          <div className="space-y-2">
            <div className="flex items-center justify-between">
              <label
                htmlFor="sim-prompt-input"
                className="text-xs font-medium text-zinc-700 dark:text-zinc-300"
              >
                {t("sim.promptTitle")}
              </label>
              <div className="flex gap-1">
                {PRESET_PROMPT_KEYS.map((p, i) => (
                  <button
                    key={i}
                    type="button"
                    onClick={() => setPrompt(t(p))}
                    className="chip border border-zinc-200 dark:border-zinc-700"
                  >
                    {t("sim.presetLabel", { num: i + 1 })}
                  </button>
                ))}
              </div>
            </div>
            <input
              id="sim-prompt-input"
              type="text"
              value={prompt}
              onChange={(e) => setPrompt(e.target.value)}
              className="w-full rounded-lg border border-zinc-200 bg-zinc-50/70 px-3 py-2 text-xs text-zinc-900 focus:border-brand-500 focus:bg-white dark:border-zinc-700 dark:bg-zinc-800/70 dark:text-zinc-100"
            />

            <div className="grid grid-cols-1 gap-2 pt-1 sm:grid-cols-3" role="group" aria-label={t("sim.faultAria")}>
              <button
                type="button"
                aria-pressed={failureMode === "none"}
                onClick={() => setFailureMode("none")}
                className={`flex items-center gap-2 rounded-xl border px-3 py-2 text-left text-xs transition ${
                  failureMode === "none"
                    ? "border-brand-500 bg-brand-500/10 text-brand-800 dark:text-brand-200"
                    : "border-zinc-200 bg-white text-zinc-700 dark:border-zinc-800 dark:bg-zinc-900/60 dark:text-zinc-300"
                }`}
              >
                <Sparkles className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <div>
                  <div className="font-semibold">{t("sim.modeNoneTitle")}</div>
                  <div className="text-[11px] opacity-80">{t("sim.modeNoneDesc")}</div>
                </div>
              </button>

              <button
                type="button"
                aria-pressed={failureMode === "429_first"}
                onClick={() => setFailureMode("429_first")}
                className={`flex items-center gap-2 rounded-xl border px-3 py-2 text-left text-xs transition ${
                  failureMode === "429_first"
                    ? "border-amber-500 bg-amber-500/10 text-amber-900 dark:text-amber-200"
                    : "border-zinc-200 bg-white text-zinc-700 dark:border-zinc-800 dark:bg-zinc-900/60 dark:text-zinc-300"
                }`}
              >
                <Flame className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <div>
                  <div className="font-semibold">{t("sim.mode429Title")}</div>
                  <div className="text-[11px] opacity-80">{t("sim.mode429Desc")}</div>
                </div>
              </button>

              <button
                type="button"
                aria-pressed={failureMode === "401_refresh"}
                onClick={() => setFailureMode("401_refresh")}
                className={`flex items-center gap-2 rounded-xl border px-3 py-2 text-left text-xs transition ${
                  failureMode === "401_refresh"
                    ? "border-sky-500 bg-sky-500/10 text-sky-900 dark:text-sky-200"
                    : "border-zinc-200 bg-white text-zinc-700 dark:border-zinc-800 dark:bg-zinc-900/60 dark:text-zinc-300"
                }`}
              >
                <RefreshCw className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <div>
                  <div className="font-semibold">{t("sim.mode401Title")}</div>
                  <div className="text-[11px] opacity-80">{t("sim.mode401Desc")}</div>
                </div>
              </button>
            </div>
          </div>

          {/* 实时网关链路结果 */}
          {resultTrace && (
            <section
              aria-live="polite"
              className="space-y-3 rounded-2xl border border-zinc-200 bg-zinc-50/90 p-3.5 dark:border-zinc-800 dark:bg-zinc-950/70"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="text-xs font-semibold text-zinc-900 dark:text-zinc-100">
                  {t("sim.replayTitle", { id: resultTrace.id })}
                </span>
                <div className="flex items-center gap-1.5">
                  {runningStep >= 5 && resultTrace.cacheAffinityHit && (
                    <span className="badge border-sky-500/25 bg-sky-500/10 text-sky-700 dark:text-sky-300">
                      {t("sim.cacheAffinityHit")}
                    </span>
                  )}
                  <span
                    className={`badge ${
                      runningStep < 5
                        ? "badge-neutral"
                        : resultTrace.status === "success"
                          ? "border-emerald-500/30 bg-emerald-500/12 text-emerald-700 dark:text-emerald-300"
                          : resultTrace.status === "failover_success"
                            ? "border-amber-500/30 bg-amber-500/12 text-amber-700 dark:text-amber-300"
                            : "border-rose-500/30 bg-rose-500/12 text-rose-700 dark:text-rose-300"
                    }`}
                  >
                    {runningStep < 5
                      ? t("sim.statusReplaying")
                      : resultTrace.status === "success"
                        ? t("sim.statusSuccess")
                        : resultTrace.status === "failover_success"
                          ? t("sim.statusFailover")
                          : t("sim.statusFailed")}
                  </span>
                </div>
              </div>

              <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-5">
                {pipelineSteps.map((label, idx) => {
                  const done = runningStep >= idx + 1;
                  return (
                    <div
                      key={label}
                      className={`rounded-lg border px-2 py-1.5 text-[11px] transition ${
                        done
                          ? "border-brand-500/40 bg-brand-500/10 text-brand-900 dark:text-brand-200"
                          : "border-zinc-200 bg-white text-zinc-500 dark:border-zinc-800 dark:bg-zinc-900 dark:text-zinc-400"
                      }`}
                    >
                      <div className="font-mono text-[11px] opacity-75">STEP {idx + 1}</div>
                      <div className="mt-0.5 leading-snug font-medium">{label}</div>
                    </div>
                  );
                })}
              </div>

              <div className="space-y-1.5">
                {resultTrace.attempts.map((att, idx) => (
                  <div
                    key={`${att.accountLabel}-${att.model}-${idx}`}
                    className="flex items-start gap-2.5 rounded-xl border border-zinc-200/80 bg-white px-3 py-2 dark:border-zinc-800 dark:bg-zinc-900"
                  >
                    <UpstreamMemberIcon toolId={att.toolId} size="xs" className="mt-0.5" />
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1.5 text-xs">
                        <span className="font-semibold text-zinc-900 dark:text-zinc-100">
                          {att.accountLabel}
                        </span>
                        {att.tier && (
                          <span className={`badge ${MEMBER_TIER_META[att.tier]?.badgeClass ?? "bg-zinc-100 text-zinc-700 dark:bg-zinc-800 dark:text-zinc-300"}`}>
                            {MEMBER_TIER_META[att.tier]?.shortLabel ?? att.tier}
                          </span>
                        )}
                        <span className="font-mono text-[11px] text-zinc-500">{att.model}</span>
                        <span className="font-mono text-[11px] tabular-nums text-zinc-500 dark:text-zinc-400">
                          {att.latencyMs}ms
                        </span>
                        {att.outcome === "ok" ? (
                          <CheckCircle2 className="h-3.5 w-3.5 text-emerald-500" aria-hidden="true" />
                        ) : (
                          <ShieldAlert className="h-3.5 w-3.5 text-amber-500" aria-hidden="true" />
                        )}
                      </div>
                      <p className="mt-0.5 text-[11px] text-zinc-600 dark:text-zinc-400">
                        {att.detail}
                      </p>
                    </div>
                  </div>
                ))}
              </div>
            </section>
          )}
        </div>

        <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-t border-zinc-200 bg-zinc-50/70 px-5 py-3 dark:border-zinc-800 dark:bg-zinc-900/70">
          <div className="flex items-center gap-1.5">
            {resultTrace && onOpenRoutingView && (
              <button
                type="button"
                onClick={() => {
                  onClose();
                  onOpenRoutingView();
                }}
                className="btn btn-sm btn-ghost gap-1 text-brand-700 dark:text-brand-300"
              >
                {t("sim.goRoutingView")}
                <ArrowRight className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            )}
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <button type="button" onClick={onClose} className="btn btn-md btn-secondary">
              {t("common.close")}
            </button>
            {resultTrace && (
              <button
                type="button"
                onClick={() => {
                  setFailureMode("none");
                  void executeSimulation("none");
                }}
                disabled={!activePool || !effectiveModelId}
                className="btn btn-md btn-brand-soft gap-1.5"
              >
                <Sparkles className="h-3.5 w-3.5" aria-hidden="true" />
                {t("sim.sendAnotherTurn")}
              </button>
            )}
            <button
              type="button"
              onClick={() => void executeSimulation()}
              disabled={!activePool || !effectiveModelId}
              className="btn btn-md btn-primary gap-1.5"
            >
              <Play className="h-3.5 w-3.5" aria-hidden="true" />
              {t("sim.sendRequest")}
            </button>
          </div>
        </div>
    </Modal>
  );
}
