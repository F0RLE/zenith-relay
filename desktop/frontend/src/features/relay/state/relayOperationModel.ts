import type { FeedbackError } from "./feedback";

export type Feedback = { kind: "success" | "error"; key: string; error?: FeedbackError; refreshCardId?: string } | null;

/** A user-cancelled action settles without feedback, follow-up work or refresh. */
export const OPERATION_CANCELLED = Symbol("relay-operation-cancelled");

export type PerformOptions = {
  /** Finish a dependent step before refreshing, only while the operation is current. */
  afterWork?: () => Promise<unknown>;
  /** Describe the completed step separately from the failed follow-up. */
  afterWorkFailureKey?: string;
  /** Report the command result immediately. The snapshot refreshes afterwards and cannot undo that result. */
  backgroundRefresh?: boolean;
  /** Skip runtime reads for stateless actions or when a dependent step owns the refresh. */
  skipRefresh?: boolean;
  /** Read committed partial changes after failure, preserving the original error. */
  refreshOnError?: boolean;
  /** Keep other controls usable. The command still runs and reports its own result. */
  uiLock?: boolean;
  /** Track this read on its own card instead of taking the global UI lock. */
  refreshCardId?: string;
  /** Keep an operation error local to the surface that initiated it. */
  reportError?: boolean;
  onError?: (error: FeedbackError, key: string) => void;
};

export type ResolvedOperationError = {
  key: string;
  error: FeedbackError;
};

export type RelayOperationInput = {
  work: () => Promise<unknown>;
  refresh: () => Promise<void>;
  isCurrent: () => boolean;
  successKey?: string;
  options?: PerformOptions;
  resolveError: (error: unknown) => ResolvedOperationError;
  setFeedback: (feedback: Exclude<Feedback, null>) => void;
  settle: () => void;
};

/**
 * Execute one mutation without owning React state. The caller supplies the
 * operation-revision guard so an older completion cannot refresh or overwrite
 * feedback for a newer operation.
 */
export async function runRelayOperation({
  work,
  refresh,
  isCurrent,
  successKey,
  options,
  resolveError,
  setFeedback,
  settle,
}: RelayOperationInput): Promise<boolean> {
  let phase: "work" | "followUp" | "refresh" = "work";
  const report = (cause: unknown) => {
    const resolved = resolveError(cause);
    const key = phase === "refresh" ? "feedback.completedRefreshFailed"
      : phase === "followUp" ? options?.afterWorkFailureKey ?? "feedback.followUpFailed" : resolved.key;
    try {
      options?.onError?.(resolved.error, key);
    } catch {
      // Optional UI callbacks cannot change the command result.
    }
    // The initiating dialog may have closed after a successful background write.
    if (options?.reportError !== false || (phase === "refresh" && options.backgroundRefresh)) {
      setFeedback({ kind: "error", key, error: resolved.error });
    }
  };
  try {
    const result = await work();
    if (!isCurrent() || result === OPERATION_CANCELLED) return false;
    if (options?.afterWork) {
      phase = "followUp";
      await options.afterWork();
      if (!isCurrent()) return false;
    }
    phase = "refresh";
    if (options?.skipRefresh || options?.backgroundRefresh) {
      if (successKey) setFeedback({ kind: "success", key: successKey });
      // The command result must not wait for the snapshot. A failed refresh
      // is reported separately and does not undo a command that already ran.
      if (!options.skipRefresh && isCurrent()) {
        void Promise.resolve().then(() => {
          // Ownership can change between scheduling and starting this read.
          if (isCurrent()) return refresh();
          return undefined;
        }).then(() => undefined, (cause: unknown) => {
          if (isCurrent()) report(cause);
        });
      }
      return true;
    }
    await refresh();
    if (!isCurrent()) return false;
    if (successKey) setFeedback({ kind: "success", key: successKey });
    return true;
  } catch (cause) {
    if (!isCurrent()) return false;
    if (phase !== "refresh" && options?.refreshOnError && !options.skipRefresh) {
      try { await refresh(); } catch { /* Keep the original failure even if the read throws synchronously. */ }
      if (!isCurrent()) return false;
    }
    report(cause);
    return false;
  } finally {
    if (isCurrent()) settle();
  }
}

/**
 * Keep the value returned by work. `ok` is still the operation result, so a
 * later refresh failure leaves the value in place. `value` stays undefined
 * until work returns; a returned null stays null.
 */
export async function captureOperationResult<T>(
  run: (work: () => Promise<unknown>) => Promise<boolean>,
  work: () => Promise<T>,
): Promise<{ ok: boolean; value: T | undefined }> {
  let operationResult: T | undefined;
  let captured = false;
  const ok = await run(async () => {
    operationResult = await work();
    captured = true;
    return operationResult;
  });
  return { ok, value: captured ? operationResult : undefined };
}
