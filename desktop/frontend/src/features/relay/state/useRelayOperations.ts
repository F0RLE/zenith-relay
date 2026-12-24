import { useCallback, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useCardRefreshes } from "@shared/accounts/useCardRefreshes";
import { relayCommands } from "../api/commands";
import { poolConnectionPhase } from "../poolMembership";
import { sanitizeFeedbackError } from "./feedback";
import {
  runRelayOperation,
  type Feedback,
  type PerformOptions,
} from "./relayOperationModel";

type Refresh = () => Promise<void>;

/** Own mutation concurrency, progress, and feedback independently of runtime state. */
export function useRelayOperations() {
  const { i18n, t } = useTranslation();
  const [busy, setBusy] = useState<string | null>(null);
  const [feedback, setFeedback] = useState<Feedback>(null);
  const [poolConnectionFailed, setPoolConnectionFailed] = useState(false);
  const operationRevision = useRef(0);
  const operationEpoch = useRef(0);
  const { states: cardRefreshes, start, reset } = useCardRefreshes();

  const performOperation = useCallback(async (
    operationId: string,
    work: () => Promise<unknown>,
    refresh: Refresh,
    successKey?: string,
    options?: PerformOptions,
  ) => {
    const card = options?.refreshCardId;
    const finish = card ? start(card) : undefined;
    if (card && !finish) return false;
    const locksInterface = !card && options?.uiLock !== false;
    const epoch = operationEpoch.current;
    const revision = locksInterface ? ++operationRevision.current : operationRevision.current;
    const isCurrent = () => operationEpoch.current === epoch
      && (!locksInterface || revision === operationRevision.current);
    if (locksInterface) {
      setBusy(operationId);
      setFeedback(null);
    }
    const completed = await runRelayOperation({
      work,
      refresh,
      isCurrent,
      ...(successKey !== undefined ? { successKey } : {}),
      options: {
        ...options,
        onError: (error, key) => {
          // A caller-provided feedback hook is UI code.  It must not be able
          // to turn an already handled command failure into an unhandled
          // rejection (or prevent the diagnostic record from being written).
          try {
            options?.onError?.(error, key);
          } catch {
            // Keep the operation failure isolated from optional UI callbacks.
          }
          void relayCommands.recordFrontendDiagnostic({
            source: `relay-operation:${key}`,
            operation: operationId,
            code: error.code,
            message: error.message,
          }).catch(() => undefined);
        },
      },
      resolveError: (cause) => {
        const fallback = typeof cause === "string" && /^[a-z][a-z0-9_]*$/.test(cause) && i18n.exists(`errors.${cause}`)
          ? cause : "general";
        const error = sanitizeFeedbackError(cause, fallback, t("errors.general"));
        const key = operationId === "codex-websockets-restart" ? "feedback.restartFailed"
          : error.reason === "codex_login_missing" || error.reason === "codex_voice_conflict" ? `errors.${error.reason}`
          : /^[a-z][a-z0-9_]*$/.test(error.code) && i18n.exists(`errors.${error.code}`)
          ? `errors.${error.code}` : "errors.general";
        return { key, error };
      },
      setFeedback: next => {
        if (!card) setFeedback(next);
        else if (next.kind === "error") setFeedback({ ...next, refreshCardId: card });
      },
      settle: () => {
        if (locksInterface && isCurrent()) setBusy(null);
      },
    });
    finish?.(completed);
    if (card && completed && isCurrent()) {
      setFeedback(previous => previous?.refreshCardId === card ? null : previous);
    }
    // Dismissing an error cannot turn a saved profile with a failed launch into a successful setup.
    if (isCurrent() && poolConnectionPhase(operationId) === "profile") setPoolConnectionFailed(!completed);
    return completed;
  }, [i18n, t, start]);

  const cancelOperations = useCallback(() => {
    operationEpoch.current += 1;
    operationRevision.current += 1;
    reset();
    setBusy(null);
    setFeedback(null);
    setPoolConnectionFailed(false);
  }, [reset]);

  const clearFeedback = useCallback(() => setFeedback(null), []);

  const reportErrorFeedback = useCallback((cause: unknown, key: string, fallbackCode: string) => {
    setFeedback({
      kind: "error",
      key,
      error: sanitizeFeedbackError(cause, fallbackCode, t(key)),
    });
  }, [t]);

  return {
    busy,
    cardRefreshes,
    feedback,
    poolConnectionFailed,
    performOperation,
    cancelOperations,
    clearFeedback,
    reportErrorFeedback,
  };
}
