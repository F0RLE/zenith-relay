import { Loader, RefreshCw } from "../../ui/Icons";
import { LoginCodeCopy, type LoginCodeActions } from "./AccountLoginCode";
import type { ReadEmailCode } from "./emailCode";
import { useEmailCode } from "./useEmailCode";

export type EmailCodeOptions = {
  target: (email: string, link: string) => string | null;
  read: ReadEmailCode;
  label: string;
  errorLabel: string;
  unavailableLabel: string;
  refreshLabel: string;
};

export function AccountEmailCode({ email, link, read, label, errorLabel, unavailableLabel,
  refreshLabel, ...actions }: EmailCodeOptions & LoginCodeActions & { email: string; link: string }) {
  const { code, loading, refresh } = useEmailCode(email, link, read);

  return <div className="account-email-code" role="group" aria-label={label}>
    <span className="account-code-label">{label}</span>
    {code === null
      ? <strong role="status" tabIndex={0} aria-label={errorLabel} data-relay-tooltip={errorLabel}>{unavailableLabel}</strong>
      : <strong dir="ltr">{code ?? "—"}</strong>}
    <button type="button" className="relay-icon-button account-code-extra" disabled={loading}
      aria-label={refreshLabel} data-relay-tooltip={refreshLabel} aria-busy={loading} onClick={refresh}>
      {loading ? <Loader className="spin" aria-hidden /> : <RefreshCw aria-hidden />}
    </button>
    {code && <LoginCodeCopy code={code} label={label} {...actions} />}
  </div>;
}
