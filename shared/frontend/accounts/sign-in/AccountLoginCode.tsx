import { useEffect, useState } from "react";
import { useCopyFeedback } from "../../hooks/useCopyFeedback";
import { secondsUntil, useRelativeTimeClock } from "../../hooks/useRelativeTimeClock";
import { Check, Copy } from "../../ui/Icons";
import { isTotpPreviewCurrent, useTotpPreview, type ReadTotpPreview } from "./useTotpPreview";

export type LoginCodeActions = {
  write: (code: string) => Promise<void>;
  copyLabel: (field: string) => string;
  copied: string;
  copyFailed: string;
};

export type TotpCodeOptions = {
  read: ReadTotpPreview;
  label: string;
  formatRemaining: (seconds: number) => string;
};

export function LoginCodeCopy({ code, label, write, copyLabel, copied, copyFailed, disabled }: LoginCodeActions & {
  code: string;
  label: string;
  disabled?: boolean;
}) {
  const { status, copy, reset } = useCopyFeedback(write, 1_500);
  const [pending, setPending] = useState(false);
  useEffect(() => {
    reset();
    setPending(false);
  }, [code, reset]);

  async function onCopy() {
    if (disabled || pending) return;
    setPending(true);
    if (await copy(code)) setPending(false);
  }
  const done = status === "copied";
  const failed = status === "failed";
  const action = done ? copied : copyLabel(failed ? copyFailed : label);
  return <button type="button" className="relay-icon-button account-login-copy"
    aria-label={action} data-relay-tooltip={failed ? copyFailed : action} aria-live="polite"
    data-copied={done} disabled={pending || disabled} onClick={onCopy}>
    {done ? <Check aria-hidden /> : <Copy aria-hidden />}
  </button>;
}

export function AccountLoginCode({ secret, read, write, label, formatRemaining, disabled, ...actions }: TotpCodeOptions & LoginCodeActions & {
  secret: string;
  disabled: boolean;
}) {
  const { preview, refresh } = useTotpPreview(secret, read);
  const nowMs = useRelativeTimeClock([preview?.expiresAtMs]);
  if (!secret.trim()) return null;
  const active = preview && isTotpPreviewCurrent(preview, nowMs) ? preview : null;
  async function copyCurrent() {
    // Only a locally timed preview is usable directly during the click.
    // The preview hook drops refreshes after the secret changes or the panel closes.
    const fresh = preview?.validFromMs !== undefined && isTotpPreviewCurrent(preview, Date.now())
      ? preview : await refresh();
    if (!fresh || !isTotpPreviewCurrent(fresh, Date.now())) throw new Error("Expired preview");
    await write(fresh.code);
  }
  return <div className="account-login-code" role="group" aria-label={label}>
    <span className="account-code-label">{label}</span>
    <strong dir="ltr">{active?.code ?? "—"}</strong>
    {active && <small className="account-code-extra">{formatRemaining(secondsUntil(active.expiresAtMs, nowMs))}</small>}
    {preview && <LoginCodeCopy key={preview.validFromMs} code={preview.code} label={label}
      disabled={disabled} write={copyCurrent} {...actions} />}
  </div>;
}
