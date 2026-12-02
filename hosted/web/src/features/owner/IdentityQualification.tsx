import { useRef, useState, type FormEvent } from "react";
import { changeCustomerAccess, OwnerConfirmationCancelled, ownerConfirmationMessage } from "../../api/ownerSession";
import { ControlError, uuidText } from "../../api/control";
import type { readReadiness } from "../../api/ownerReadiness";
import { ownerLoginHref } from "../../api/ownerUsage";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";

type View = Awaited<ReturnType<typeof readReadiness>>;
const errors: Partial<Record<string, MessageKey>> = {
  invalid_scope: "customer.reviewInvalid",
  revision_conflict: "customer.scopeChanged",
};

export function IdentityQualification({ csrf, view, onChange }: { csrf: string; view: View; onChange: (mode: View["mode"]) => void }) {
  const { t } = useLocale();
  const [input, setInput] = useState("");
  const [error, setError] = useState<MessageKey>();
  const [busy, setBusy] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const flight = useRef(false);
  const operation = useRef<string | undefined>(undefined);
  const pause = view.mode === "qualification";
  const ids = pause ? [] : input.trim().split(/[\s,]+/).filter(Boolean);
  const valid = pause ? confirm : ids.length > 0 && ids.length <= 16
    && ids.every(id => uuidText.test(id)) && new Set(ids.map(id => id.toLowerCase())).size === ids.length;
  const stale = error === "customer.scopeChanged";
  async function submit(e: FormEvent) {
    e.preventDefault();
    if (flight.current || !valid || stale) return;
    flight.current = true; setBusy(true); setError(undefined);
    try {
      await changeCustomerAccess(csrf, operation.current ??= crypto.randomUUID(), view.revision, ids, pause);
      onChange(pause ? "maintenance" : "qualification");
    } catch (err) {
      if (err instanceof OwnerConfirmationCancelled) return;
      if (err instanceof ControlError && err.status === 401) location.replace(ownerLoginHref(location));
      else setError(ownerConfirmationMessage(err) ??
        (err instanceof ControlError && err.code ? errors[err.code] : undefined) ?? "customer.scopeFailed");
    } finally { flight.current = false; setBusy(false); }
  }
  if (!pause && !view.identityConfigured) return null;
  return <form className="owner-setup-form readiness-form" aria-busy={busy} onSubmit={e => void submit(e)}>
    {!pause && <label>{t("customer.reviewIds")}<input value={input} spellCheck={false} autoComplete="off" maxLength={640}
      disabled={busy || stale} onChange={e => { operation.current = undefined; setError(undefined); setInput(e.target.value); }} /></label>}
    {error && <p role="alert">{t(error)}</p>}
    {pause && confirm && <p id="maintenance-effects">{t("readiness.pauseEffects")}</p>}
    <div className="readiness-actions">
      {pause && <button className="key-button key-secondary" type="button" disabled={busy || stale}
        aria-expanded={confirm} onClick={() => setConfirm(v => !v)}>
        {t(confirm ? "common.cancel" : "customer.pause")}</button>}
      {(!pause || confirm) && <button className="key-button key-primary" type="submit" disabled={!valid || busy || stale}
        aria-describedby={pause ? "maintenance-effects" : undefined}>
        {t(pause ? "readiness.confirmPause" : "customer.approve")}</button>}
    </div>
  </form>;
}
