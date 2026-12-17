import { useCallback, useEffect, useId, useRef, useState } from "react";
import { CheckCircle2, ExternalLink, Loader2 } from "lucide-react";
import { useQwitch } from "../context/QwitchContext";
import { ToolBrandIcon } from "./ToolBrandIcon";
import { Modal, ModalBody, ModalFooter, ModalHeader } from "./ui/Modal";
import { useI18n } from "../i18n";
import { accountDisplayLabel } from "../domain/accountLabel";
import { localizeBackendError } from "../i18n/backendErrors";
import type { AccountSummary } from "../types/qwitch";

type Phase = "intro" | "switching" | "waiting" | "done" | "error";

/** 轮询间隔与总窗口：客户端启动 + 用户点签到通常 10~30 秒。 */
const POLL_INTERVAL_MS = 5000;
const POLL_WINDOW_MS = 90_000;

interface DoubaoManualClaimModalProps {
  account: AccountSummary | null;
  /** 纯 HTTP 领取失败时服务端给的原因，展示在弹窗顶部，避免用户一头雾水。 */
  initialMessage?: string;
  onClose: () => void;
}

/**
 * 豆包「打开客户端手动签到」引导弹窗。
 *
 * 背景：签到写接口不总是接受非桌面在登账号的纯 HTTP 请求；与其串行杀/启客户端
 * 批量撞墙，不如把最后一步交给用户——切到该账号、拉起客户端、用户点一下签到，
 * Qwitch 负责轮询核验并如实回报结果。
 */
export function DoubaoManualClaimModal({
  account,
  initialMessage,
  onClose,
}: DoubaoManualClaimModalProps) {
  const { switchAccountForClaim, verifyClaimStatus } = useQwitch();
  const { t } = useI18n();
  const displayLabel = account ? accountDisplayLabel(account, t) : "";
  const titleId = useId();
  // 客户端已经在该账号上时（isActiveOnClient），不需要再走「打开客户端」，
  // 直接进入等待签到状态。
  const [phase, setPhase] = useState<Phase>(
    account?.isActiveOnClient ? "waiting" : "intro"
  );
  const [error, setError] = useState("");
  const [checking, setChecking] = useState(false);
  const [secondsLeft, setSecondsLeft] = useState(POLL_WINDOW_MS / 1000);
  // 本次流程是否已经由我们拉起过客户端。账号本来就在登时直接进 waiting，
  // 此时客户端可能压根没运行——不能显示「已打开客户端」，也要给出拉起入口。
  const [clientOpened, setClientOpened] = useState(false);
  const aliveRef = useRef(true);
  const checkingRef = useRef(false);
  const verifyTimerRef = useRef<number | null>(null);
  const activeAccountIdRef = useRef<string | null>(null);
  const accountId = account?.id ?? null;

  const clearVerifyTimer = useCallback(() => {
    if (verifyTimerRef.current !== null) {
      window.clearTimeout(verifyTimerRef.current);
      verifyTimerRef.current = null;
    }
  }, []);

  // 每次换账号重新开始，避免上一个账号的 done/error 状态串台
  useEffect(() => {
    activeAccountIdRef.current = accountId;
    clearVerifyTimer();
    if (!accountId) return;
    setPhase(account?.isActiveOnClient ? "waiting" : "intro");
    setError("");
    setChecking(false);
    setClientOpened(false);
    setSecondsLeft(POLL_WINDOW_MS / 1000);
    // 只在换账号时重置；isActiveOnClient 变化不重开流程
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [accountId, clearVerifyTimer]);

  useEffect(() => {
    aliveRef.current = true;
    return () => {
      aliveRef.current = false;
      clearVerifyTimer();
    };
  }, [clearVerifyTimer]);

  const runVerify = useCallback(async (): Promise<boolean> => {
    if (!accountId || checkingRef.current) return false;
    checkingRef.current = true;
    setChecking(true);
    try {
      const status = await verifyClaimStatus(accountId);
      if (!aliveRef.current) return false;
      if (status === "claimed") {
        setPhase("done");
        return true;
      }
      return false;
    } catch {
      // 轮询期间的单次失败不打断流程，下一拍继续
      return false;
    } finally {
      checkingRef.current = false;
      if (aliveRef.current) setChecking(false);
    }
  }, [accountId, verifyClaimStatus]);

  // 进入等待态后自动轮询；窗口结束仍没结果就停在「可手动核验」
  useEffect(() => {
    if (phase !== "waiting" || !accountId) return;
    const timer = window.setInterval(() => {
      setSecondsLeft((prev) => {
        if (prev <= POLL_INTERVAL_MS / 1000) {
          window.clearInterval(timer);
          return 0;
        }
        return prev - POLL_INTERVAL_MS / 1000;
      });
      void runVerify();
    }, POLL_INTERVAL_MS);
    return () => window.clearInterval(timer);
  }, [phase, accountId, runVerify]);

  if (!account) return null;

  const isBusy = phase === "switching";
  const isWaiting = phase === "waiting";

  const handleOpenClient = async () => {
    setError("");
    setPhase("switching");
    try {
      await switchAccountForClaim(account.id);
      if (!aliveRef.current) return;
      setPhase("waiting");
      setClientOpened(true);
      setSecondsLeft(POLL_WINDOW_MS / 1000);
      // 给客户端留出启动时间再开始核验，避免一上来就报「未签到」
      const startedAccountId = account.id;
      clearVerifyTimer();
      verifyTimerRef.current = window.setTimeout(() => {
        verifyTimerRef.current = null;
        if (aliveRef.current && activeAccountIdRef.current === startedAccountId) {
          void runVerify();
        }
      }, 8000);
    } catch (err) {
      if (!aliveRef.current) return;
      setError(localizeBackendError(String(err)));
      setPhase("error");
    }
  };

  return (
    <Modal
      open
      onClose={onClose}
      labelledBy={titleId}
      disableClose={isBusy}
      flush
      maxWidthClass="max-w-md"
    >
      <ModalHeader
        id={titleId}
        title={t("claim.manual.title")}
        description={`${displayLabel} · ${account.uidMasked}`}
        icon={<ToolBrandIcon toolId={account.toolId} size="md" decorative />}
        iconTone="raw"
        onClose={!isBusy ? onClose : undefined}
        closeLabel={t("common.close")}
      />

      {phase === "intro" && (
        <>
          <ModalBody className="space-y-3">
            {initialMessage && (
              <div className="rounded-xl border border-amber-500/25 bg-amber-500/5 p-3 text-xs leading-relaxed text-zinc-700 dark:text-zinc-300">
                {initialMessage}
              </div>
            )}
            <p className="text-xs leading-relaxed text-zinc-600 dark:text-zinc-400">
              {t("claim.manual.desc")}
            </p>
            <ol className="space-y-2 text-xs text-zinc-700 dark:text-zinc-300">
              {(["claim.manual.step1", "claim.manual.step2", "claim.manual.step3"] as const).map(
                (key, idx) => (
                  <li key={key} className="flex items-start gap-2">
                    <span className="mt-0.5 flex h-4 w-4 shrink-0 items-center justify-center rounded-full bg-zinc-200 text-label-xs font-semibold text-zinc-700 dark:bg-zinc-700 dark:text-zinc-200">
                      {idx + 1}
                    </span>
                    <span>{t(key)}</span>
                  </li>
                )
              )}
            </ol>
          </ModalBody>
          <ModalFooter>
            <button
              type="button"
              onClick={onClose}
              className="btn btn-md btn-secondary shrink-0 whitespace-nowrap"
            >
              {t("common.cancel")}
            </button>
            <button
              type="button"
              onClick={() => void handleOpenClient()}
              className="btn btn-md btn-primary shrink-0 gap-1.5 whitespace-nowrap"
            >
              <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
              {t("claim.manual.open")}
            </button>
          </ModalFooter>
        </>
      )}

      {phase === "switching" && (
        <ModalBody>
          <div
            role="status"
            aria-live="polite"
            className="modal-section flex items-center gap-2 text-xs font-medium text-zinc-700 dark:text-zinc-200"
          >
            <Loader2 className="h-4 w-4 shrink-0 animate-spin text-zinc-500" aria-hidden="true" />
            <span>{t("claim.manual.switching")}</span>
          </div>
        </ModalBody>
      )}

      {isWaiting && (
        <>
          <ModalBody className="space-y-3">
            {/* 纯 HTTP 失败的服务端原因必须在这里也显示：在登账号是直接进 waiting 的，
                只在 intro 里渲染会把「为什么没领成功」整个丢掉。 */}
            {initialMessage && (
              <div className="rounded-xl border border-amber-500/25 bg-amber-500/5 p-3 text-xs leading-relaxed text-zinc-700 dark:text-zinc-300">
                {initialMessage}
              </div>
            )}
            <div className="modal-section space-y-2.5">
              <div
                role="status"
                aria-live="polite"
                className="flex items-center gap-2 text-xs font-medium text-zinc-800 dark:text-zinc-100"
              >
                <Loader2 className="h-4 w-4 shrink-0 animate-spin text-zinc-500" aria-hidden="true" />
                <span>
                  {clientOpened ? t("claim.manual.waitingTitle") : t("claim.manual.waitingTitleNoOpen")}
                </span>
              </div>
              <p className="text-xs leading-relaxed text-zinc-600 dark:text-zinc-400">
                {secondsLeft > 0
                  ? t("claim.manual.waitingHint", { seconds: secondsLeft })
                  : t("claim.manual.timeoutHint")}
              </p>
              <p className="text-xs leading-relaxed text-zinc-500 dark:text-zinc-400">
                {t("claim.manual.whereHint")}
              </p>
            </div>
          </ModalBody>
          <ModalFooter className="flex-wrap">
            <button
              type="button"
              onClick={onClose}
              className="btn btn-md btn-secondary shrink-0 whitespace-nowrap"
            >
              {t("claim.manual.close")}
            </button>
            {/* 客户端可能没运行 / 已被切到别的账号：waiting 阶段也要能拉起，
                否则用户被困在「等待签到」里什么都做不了。 */}
            <button
              type="button"
              disabled={checking}
              onClick={() => void handleOpenClient()}
              className="btn btn-md btn-secondary shrink-0 gap-1.5 whitespace-nowrap disabled:opacity-45"
            >
              <ExternalLink className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              {clientOpened ? t("claim.manual.reopen") : t("claim.manual.open")}
            </button>
            <button
              type="button"
              disabled={checking}
              onClick={() => void runVerify()}
              className="btn btn-md btn-primary shrink-0 gap-1.5 whitespace-nowrap disabled:opacity-45"
            >
              {checking ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
              ) : (
                <CheckCircle2 className="h-3.5 w-3.5" aria-hidden="true" />
              )}
              {checking ? t("claim.manual.verifying") : t("claim.manual.verifyNow")}
            </button>
          </ModalFooter>
        </>
      )}

      {phase === "done" && (
        <>
          <ModalBody>
            <div className="space-y-2 rounded-xl border border-emerald-500/25 bg-emerald-500/5 p-4">
              <div
                role="status"
                aria-live="polite"
                className="flex items-center gap-2 text-sm font-semibold text-emerald-800 dark:text-emerald-300"
              >
                <CheckCircle2 className="qwt-check-pop h-4 w-4 shrink-0" aria-hidden="true" />
                <span>{t("claim.manual.doneTitle")}</span>
              </div>
              <p className="text-xs leading-relaxed text-zinc-600 dark:text-zinc-400">
                {t("claim.manual.doneHint")}
              </p>
            </div>
          </ModalBody>
          <ModalFooter>
            <button type="button" onClick={onClose} className="btn btn-md btn-primary">
              {t("common.done")}
            </button>
          </ModalFooter>
        </>
      )}

      {phase === "error" && (
        <>
          <ModalBody>
            <div className="space-y-2 rounded-xl border border-rose-500/25 bg-rose-500/5 p-4">
              <div
                role="alert"
                className="text-sm font-semibold text-rose-800 dark:text-rose-300"
              >
                {t("claim.manual.failedTitle")}
              </div>
              <p className="text-xs leading-relaxed text-zinc-700 dark:text-zinc-300">{error}</p>
            </div>
          </ModalBody>
          <ModalFooter>
            <button
              type="button"
              onClick={onClose}
              className="btn btn-md btn-secondary shrink-0 whitespace-nowrap"
            >
              {t("claim.manual.close")}
            </button>
            <button
              type="button"
              onClick={() => void handleOpenClient()}
              className="btn btn-md btn-primary shrink-0 whitespace-nowrap"
            >
              {t("claim.manual.retry")}
            </button>
          </ModalFooter>
        </>
      )}
    </Modal>
  );
}
