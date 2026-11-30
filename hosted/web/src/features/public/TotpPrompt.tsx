import { useEffect, useId, useRef, useState } from "react";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";
import "./customer-profile.css";

export function TotpPrompt({ acceptRecovery, submit, submitLabel, cancel, busy, error, hint, destructive, cancelLabel = "common.cancel" }: {
  acceptRecovery: boolean;
  submit: (code: string) => void;
  submitLabel: MessageKey;
  cancel: () => void;
  busy: boolean;
  error?: MessageKey | undefined;
  hint?: string | undefined;
  destructive?: boolean;
  cancelLabel?: MessageKey | undefined;
}) {
  const { t } = useLocale();
  const [recovery, setRecovery] = useState(false), [code, setCode] = useState("");
  const field = useRef<HTMLInputElement>(null);
  const fieldId = useId();
  const hintId = `${fieldId}-hint`;
  const valid = recovery ? /^[0-9a-f]{32}$/i.test(code) : /^\d{6}$/.test(code);
  useEffect(() => {
    field.current?.focus({ preventScroll: !acceptRecovery });
  }, [recovery, acceptRecovery]);
  useEffect(() => { if (error === "security.invalid") field.current?.select(); }, [error]);
  return <form className="customer-totp-form" onSubmit={e => { e.preventDefault(); if (valid && !busy) submit(code); }}>
    <div className="customer-totp-field">
      <div className="customer-totp-field-heading">
        <label htmlFor={fieldId}>{t(recovery ? "security.recoveryCode" : "security.code")}</label>
        {hint && <span className="customer-totp-hint" id={hintId}>{hint}</span>}
      </div>
      <input ref={field} id={fieldId} data-initial-focus aria-describedby={hint ? hintId : undefined}
        value={code} readOnly={busy} autoComplete={recovery ? "off" : "one-time-code"}
        spellCheck={false} autoCapitalize="none" inputMode={recovery ? "text" : "numeric"}
        aria-invalid={error === "security.invalid" || undefined} maxLength={recovery ? 32 : 6}
        onChange={e => setCode(e.target.value)} />
    </div>
    {error && <p className="profile-error" role="alert">{t(error)}</p>}
    <div className="profile-inline">
      <button type="submit" className={`button ${destructive ? "danger-button" : "primary-button"}`}
        disabled={!valid || busy}>{t(submitLabel)}</button>
      <button type="button" className="button quiet-button" disabled={busy} onClick={cancel}>{t(cancelLabel)}</button>
    </div>
    {acceptRecovery && <button type="button" className="button profile-text-button" disabled={busy}
      onClick={() => { setRecovery(value => !value); setCode(""); }}>
      {t(recovery ? "security.useAuthenticator" : "security.useRecovery")}
    </button>}
  </form>;
}
