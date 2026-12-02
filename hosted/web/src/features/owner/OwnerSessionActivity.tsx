import { useEffect, useRef, useState } from "react";
import { markOwnerActivity, OwnerApiError, readOwnerOverview, type OwnerSessionWindow } from "../../api/ownerSession";
import { ownerLoginHref } from "../../api/ownerUsage";
import { useLocale } from "../../i18n/LocaleProvider";
import "./owner-session-activity.css";

const activityEvents = ["pointerdown", "click", "wheel", "keydown", "input"] as const;
const activityGap = 60_000;
const warningLead = 120_000;
const expiryRecheckGap = 1_000;

export function OwnerSessionActivity({ csrf, initialWindow }: { csrf: string; initialWindow: OwnerSessionWindow }) {
  const { t } = useLocale();
  const [notice, setNotice] = useState<"idle" | "unavailable" | null>(null);
  const [continuing, setContinuing] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const continueSession = useRef<() => void>(undefined);

  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    let timing = initialWindow;
    let timer: number | undefined;
    let nextActivityAt = 0;
    let checkedWarning = false;
    let pending = false;

    function schedule(verify = true, justRead = false) {
      window.clearTimeout(timer);
      if (signal.aborted || document.hidden || pending) return;
      const now = Date.now();
      const expires = Math.min(timing.idleUntil, timing.absoluteUntil);
      const warningAt = timing.idleUntil < timing.absoluteUntil ? expires - warningLead : Infinity;
      const expired = now >= expires;
      const warning = now >= warningAt;
      if (verify && (expired || (warning && !checkedWarning))) {
        // Another tab can have renewed the same session. Reads never extend it.
        if (expired && justRead) timer = window.setTimeout(schedule, expiryRecheckGap);
        else void update(false);
        return;
      }
      setNotice(expired || (warning && !verify) ? "unavailable" : warning ? "idle" : null);
      if (!expired)
        timer = window.setTimeout(schedule, Math.max(1, (warning ? expires : Math.min(expires, warningAt)) - now));
    }

    async function readWindow() {
      const current = await readOwnerOverview(signal);
      if (current.csrf === csrf) return current.sessionWindow;
      // The cookie was replaced in another tab; discard the old workspace authorization.
      if (!signal.aborted) location.reload();
      controller.abort();
    }

    async function update(activity: boolean, manual = false) {
      if (signal.aborted || document.hidden || pending) return;
      pending = true;
      if (activity) nextActivityAt = Date.now() + activityGap;
      if (manual) setContinuing(true);
      let verify = true;
      try {
        const next = activity ? await markOwnerActivity(csrf, signal) : await readWindow();
        if (!next || signal.aborted) return;
        timing = next;
        checkedWarning = !activity && timing.idleUntil - Date.now() <= warningLead;
        if (manual && document.activeElement === button.current)
          document.getElementById("hosted-content")?.focus({ preventScroll: true });
      } catch (error) {
        if (signal.aborted) return;
        verify = false;
        nextActivityAt = Date.now() + 10_000;
        let reason = error;
        // A replacement cookie can invalidate the tab's CSRF header before its next read.
        if (activity && error instanceof OwnerApiError && error.status === 403) {
          try { await readWindow(); }
          catch (readError) { reason = readError; }
        }
        if (!signal.aborted && reason instanceof OwnerApiError && reason.status === 401) {
          controller.abort();
          location.replace(ownerLoginHref(location));
        }
      } finally {
        pending = false;
        if (!signal.aborted) {
          if (manual) setContinuing(false);
          schedule(verify, !activity);
        }
      }
    }

    function onActivity(event: Event) {
      if (!event.isTrusted || Date.now() < nextActivityAt ||
        (event.target instanceof Node && button.current?.contains(event.target))) return;
      void update(true);
    }
    function onVisibility() {
      if (!document.hidden) checkedWarning = false;
      schedule();
    }

    continueSession.current = () => { void update(true, true); };
    for (const event of activityEvents) document.addEventListener(event, onActivity, { capture: true, passive: true });
    document.addEventListener("visibilitychange", onVisibility);
    schedule();
    return () => {
      controller.abort();
      window.clearTimeout(timer);
      for (const event of activityEvents) document.removeEventListener(event, onActivity, true);
      document.removeEventListener("visibilitychange", onVisibility);
      continueSession.current = undefined;
    };
  }, [csrf, initialWindow]);

  return <div className={notice ? "owner-session-notice" : undefined}>
    <p className={notice ? undefined : "sr-only"} aria-live="polite">{notice &&
      t(notice === "idle" ? "ownerSession.idleWarning" : "ownerSession.unavailable")}</p>
    {notice && <button ref={button} className="button" type="button" aria-disabled={continuing}
      onClick={event => { if (event.isTrusted) continueSession.current?.(); }}>
      {t(notice === "idle" ? "ownerSession.continue" : "common.retry")}
    </button>}
  </div>;
}
