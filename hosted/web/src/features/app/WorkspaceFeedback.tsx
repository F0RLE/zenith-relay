import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { FeedbackStatus, feedbackDuration } from "@shared/ui/FeedbackStatus";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { Check, ChevronRight, Copy, X } from "@shared/ui/Icons";
import { ControlError, isNonNilUuid } from "@/api/control";
import { Dialog } from "@/components/Dialog";
import { TrackWorkspaceLoad } from "@/components/WorkspacePending";
import { useClipboardCopy } from "@/components/useClipboardCopy";
import { useLocale } from "@/i18n/LocaleProvider";
import { ControlFailureDetails } from "../ControlFailureDetails";

type Problem = {
  message: string;
  copyMessage?: string | undefined;
  brief?: string | undefined;
  title?: string | undefined;
  subject?: string | undefined;
  cause?: unknown;
  action?: { label: string; run: () => void } | undefined;
  keep?: "check" | "stale" | undefined;
};
type Notice = { kind: "error"; problem: Problem } | { kind: "success"; message: string };
type Feedback = { success: (message: string) => void; failure: (problem: Problem) => () => void };
const inactive: Feedback = { success: () => {}, failure: () => () => {} };
const Events = createContext(inactive);
const Slot = createContext<ReactNode>(null);

export function useWorkspaceFeedback() {
  const events = useContext(Events);
  const staging = useContext(TrackWorkspaceLoad);
  return staging ? inactive : events;
}

// A recovery action belongs to its mounted screen, not to the last render's closure.
export function useWorkspaceFailure(problem: Problem | undefined) {
  const { brief, title, subject, message, copyMessage, action, keep } = problem ?? {};
  const { failure } = useWorkspaceFeedback();
  const latest = useRef(problem);
  useLayoutEffect(() => { latest.current = problem; });
  const label = action?.label;
  // Polls can fail with a new request ID every time. Keep the original incident
  // and its timeout until the screen recovers or reports a different problem.
  useLayoutEffect(() => message ? failure({ brief, title, subject, message, copyMessage, cause: latest.current?.cause, keep,
    action: label ? { label, run: () => latest.current?.action?.run() } : undefined,
  }) : undefined, [failure, brief, title, subject, message, copyMessage, keep, label]);
}

export function WorkspaceFailure(problem: Problem) {
  useWorkspaceFailure(problem);
  return null;
}

export function WorkspaceChangeFailure({ partial, ...problem }: Problem & { partial: boolean }) {
  const { t } = useLocale();
  return <WorkspaceFailure {...problem} brief={partial ? t("feedback.partial") : problem.brief}
    title={partial ? t("change.partialTitle") : problem.title} />;
}

export function WorkspaceReadFailure({ message, cause, retry, busy }: {
  message: string; cause?: unknown; retry?: (() => void) | undefined; busy?: boolean | undefined;
}) {
  const { t } = useLocale();
  return <WorkspaceFailure brief={t("feedback.refresh")} title={t("read.staleTitle")} message={message}
    cause={cause} keep="stale" action={busy || !retry ? undefined : { label: t("common.retry"), run: retry }} />;
}

export function WorkspaceFeedbackSlot() {
  return useContext(Slot);
}

function needsRecovery(notice: Notice) {
  return notice.kind === "error" && !!notice.problem.keep;
}

function focusContent() {
  document.getElementById("hosted-content")?.focus({ preventScroll: true });
}

export function WorkspaceFeedback({ children }: { children: ReactNode }) {
  const { t } = useLocale();
  const [notices, setNotices] = useState<Notice[]>([]);
  const [opened, setOpened] = useState<Problem>();
  const [focused, setFocused] = useState<Notice>();
  const resetOnDetach = useCallback((node: HTMLDivElement | null) => {
    if (!node) setFocused(undefined);
  }, []);
  const events = useMemo<Feedback>(() => ({
    success(message) {
      setNotices(current => [...current.filter(needsRecovery), { kind: "success", message }]);
    },
    failure(problem) {
      const notice: Notice = { kind: "error", problem };
      setNotices(current => {
        const pending = current.filter(needsRecovery);
        // A new failure must not hide an outstanding write check. Closing its
        // details rotates to the next problem without discarding the check.
        if (problem.keep !== "check" && pending[0]?.kind === "error" && pending[0].problem.keep === "check")
          return [pending[0], notice, ...pending.slice(1)];
        return [notice, ...pending];
      });
      return () => setNotices(current => current.filter(item => item !== notice));
    },
  }), []);
  const current = notices[0];
  const transient = notices.find(item => !needsRecovery(item));
  const active = opened && notices.find(item => item.kind === "error" && item.problem === opened);
  useEffect(() => {
    if (!transient || active === transient || focused === transient) return;
    const timer = window.setTimeout(() => setNotices(items => items.filter(item => item !== transient)), feedbackDuration(transient.kind));
    return () => window.clearTimeout(timer);
  }, [transient, active, focused]);
  const dismiss = (notice: Notice) => setNotices(items => items.filter(item => item !== notice));
  const problem = current?.kind === "error" ? current.problem : undefined;
  const slot = current && <div className="workspace-feedback" ref={resetOnDetach}
    onFocus={() => setFocused(current)} onBlur={() => setFocused(undefined)}>
    <FeedbackStatus message={current.kind === "success" ? current.message : current.problem.brief ?? t("feedback.failed")}
      label={t("feedback.details")} onOpen={problem && (() => setOpened(problem))}>
      {problem ? <ChevronRight aria-hidden /> : <button type="button" className="relay-icon-button" aria-label={t("common.close")}
        onClick={() => { dismiss(current); focusContent(); }}><X aria-hidden /></button>}
    </FeedbackStatus>
  </div>;
  return <Events.Provider value={events}>
    <Slot.Provider value={slot}>{children}</Slot.Provider>
    {opened && <FeedbackDialog problem={opened} action={active && opened.action} close={() => {
      setOpened(undefined);
      if (active && !needsRecovery(active)) dismiss(active);
      else if (active) setNotices(items => [...items.filter(item => item !== active), active]);
    }} />}
  </Events.Provider>;
}

function FeedbackDialog({ problem, action, close }: {
  problem: Problem; action: Problem["action"]; close: () => void;
}) {
  const { t } = useLocale();
  const { status, copy } = useClipboardCopy(1800);
  const { message, cause, subject } = problem;
  const title = problem.title ?? problem.brief ?? t("feedback.failed");
  const Icon = status === "copied" ? Check : Copy;
  // Only localized copy and allowlisted diagnostics. Never copy a resource label or error body.
  const text = [title, problem.copyMessage ?? message];
  if (cause instanceof ControlError) {
    text.push(`HTTP ${cause.status}`);
    if (isNonNilUuid(cause.requestId)) text.push(`${t("request.requestId")}: ${cause.requestId}`);
  }
  return <Dialog className="workspace-feedback-dialog" title={title} onClose={close} focusFallback={focusContent}
    footer={<>
      <button type="button" className="relay-button secondary" aria-label={t("feedback.copy")} onClick={() => void copy(text.join("\n"))}>
        <Icon aria-hidden /><span aria-live="polite">{t(status === "copied" ? "common.copied" : "feedback.copy")}</span>
      </button>
      {action && <button type="button" className="relay-button primary" onClick={() => {
        close();
        action.run();
        // A pending check can remove the dialog's return target on the next render.
        requestAnimationFrame(() => { if (document.activeElement === document.body) focusContent(); });
      }}>
        {action.label}
      </button>}
    </>}>
    <FailureNotice message={<>{subject && <strong dir="auto">{subject}</strong>}{message}</>}
      details={<ControlFailureDetails error={cause} />} />
    {status === "failed" && <p className="form-note" role="status">{t("common.copyUnavailable")}</p>}
  </Dialog>;
}
