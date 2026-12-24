import { useRef, useState, type FormEvent } from "react";
import { changeCustomerAccess, OwnerConfirmationCancelled, ownerConfirmationMessage } from "@/api/owner/ownerSession";
import { ControlError, isUuid } from "@/api/control";
import type { readReadiness } from "@/api/owner/ownerReadiness";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { useWorkspaceFeedback } from "@/features/app/WorkspaceFeedback";
import type { MessageKey } from "@/i18n/types";

type View = Awaited<ReturnType<typeof readReadiness>>;
const errors: Partial<Record<string, MessageKey>> = {
  invalid_scope: "customer.reviewInvalid",
  revision_conflict: "customer.scopeChanged",
};

export function IdentityQualification({ csrf, view, runtime, onChange }: {
  csrf: string; view: View; runtime: boolean; onChange: (mode: View["mode"]) => void;
}) {
  const { t } = useLocale();
  const { success } = useWorkspaceFeedback();
  const [input, setInput] = useState("");
  const [error, setError] = useState<MessageKey>();
  const [busy, setBusy] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const flight = useRef(false);
  const operation = useRef<string | undefined>(undefined);
  const pause = view.mode === "qualification";
  const ids = pause || runtime ? [] : input.trim().split(/[\s,]+/).filter(Boolean);
  const valid = pause ? confirm : runtime || ids.length > 0 && ids.length <= 16
    && ids.every(isUuid) && new Set(ids).size === ids.length;
  const stale = error === "customer.scopeChanged";
  async function submit(e: FormEvent) {
    e.preventDefault();
    if (flight.current || !valid || stale) return;
    flight.current = true; setBusy(true); setError(undefined);
    try {
      await changeCustomerAccess(csrf, operation.current ??= crypto.randomUUID(), view.revision, ids, pause, runtime);
      operation.current = undefined;
      setConfirm(false);
      success(t("feedback.saved"));
      onChange(pause ? "maintenance" : "qualification");
    } catch (err) {
      if (err instanceof OwnerConfirmationCancelled) return;
      if (!redirectOnOwnerUnauthorized(err)) setError(ownerConfirmationMessage(err) ??
        (err instanceof ControlError && err.code && Object.hasOwn(errors, err.code) ? errors[err.code] : undefined) ?? "customer.scopeFailed");
    } finally { flight.current = false; setBusy(false); }
  }
  if (!pause && !runtime && !view.identityConfigured) return null;
  return <form className="owner-setup-form readiness-form" aria-busy={busy} onSubmit={e => void submit(e)}>
    {!pause && !runtime && <label>{t("customer.reviewIds")}<input value={input} spellCheck={false} autoComplete="off" maxLength={640}
      disabled={busy || stale} onChange={e => { operation.current = undefined; setError(undefined); setInput(e.target.value); }} /></label>}
    {error && <FailureNotice message={t(error)} />}
    {pause && confirm && <p id="maintenance-effects">{t(runtime ? "readiness.runtimePauseEffects" : "readiness.pauseEffects")}</p>}
    <div className="readiness-actions">
      {pause && <button className="key-button key-secondary" type="button" disabled={busy || stale}
        aria-expanded={confirm} onClick={() => setConfirm(v => !v)}>
        {t(confirm ? "common.cancel" : "customer.pause")}</button>}
      {(!pause || confirm) && <button className="key-button key-primary" type="submit" disabled={!valid || busy || stale}
        aria-describedby={pause ? "maintenance-effects" : undefined}>
        {t(pause ? "readiness.confirmPause" : runtime ? "connections.resume" : "customer.approve")}</button>}
    </div>
  </form>;
}
