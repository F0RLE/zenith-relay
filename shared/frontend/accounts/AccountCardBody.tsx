import { useId, type ReactNode } from "react";
import { KeyRound, LogIn } from "../ui/Icons";
import { accountSignInMethods, type AccountSignInMethod } from "./sign-in/accountSignInMethods";
import "./accountCardBody.css";

type Metric = { label: string; value: string; hint: string };
type PurchaseAction = { label: string; open: () => void };

export function AccountQuotaSignIn({ title, options, disabled }: {
  title: string; disabled: boolean;
  options: readonly { method: AccountSignInMethod; label: string; saved: boolean; start: () => void }[];
}) {
  const labelId = useId();
  return <div className="account-quota-sign-in" role="group" aria-labelledby={labelId}>
    <span className="account-quota-refresh-state" id={labelId}><LogIn aria-hidden />{title}</span>
    <div className="account-quota-sign-in-actions">
      {options.map(({ method, label, saved, start }) =>
        <button key={method} type="button" className="relay-button secondary" aria-haspopup="dialog"
          aria-label={label} data-relay-tooltip={saved ? label : undefined} disabled={disabled} onClick={start}>
          <span>{accountSignInMethods[method]}</span>
        </button>)}
    </div>
  </div>;
}

export function AccountTokenLine({ className, label, hint, remaining, renewing, retry }: {
  className: string; label: string; hint: string; remaining: string; renewing?: boolean; retry?: boolean;
}) {
  return <div className={className} tabIndex={0} aria-label={label} data-relay-tooltip={hint}
    aria-busy={renewing || undefined} data-token-state={renewing ? "renewing" : retry ? "retry" : undefined}>
    <KeyRound aria-hidden /><span>{remaining}</span>
  </div>;
}

/** Hosts supply the actions and localized amounts. Keep the order and tab stops identical. */
export function AccountCardBody({ quotaClass, quota, issue, reset, credits, token, subscription, values }: {
  quotaClass: string; quota: ReactNode; issue?: ReactNode; reset?: ReactNode;
  credits?: ReactNode; token?: ReactNode; subscription?: ReactNode; values?: ReactNode;
}) {
  return <>
    <div className={quotaClass}>{quota}{issue}{reset}</div>
    {credits}
    {token}
    {subscription}
    {values}
  </>;
}

export function AccountCardValues({ className, usage, remaining, payback, paid, purchase }: {
  className: string; usage: Metric; remaining?: Metric | undefined; payback: Metric; paid: boolean;
  purchase?: PurchaseAction | undefined;
}) {
  return <dl className={className} data-columns={remaining ? 3 : 2}>
    <div tabIndex={0} data-relay-tooltip={usage.hint}><dt>{usage.label}</dt><dd>{usage.value}</dd></div>
    {remaining && <div tabIndex={0} data-relay-tooltip={remaining.hint}><dt>{remaining.label}</dt><dd>{remaining.value}</dd></div>}
    <div tabIndex={purchase ? undefined : 0} data-relay-tooltip={purchase ? undefined : payback.hint}
      data-paid={paid || undefined} data-state={paid ? "paid" : undefined}>
      <dt>{payback.label}</dt>
      <dd>{purchase ? <button className="account-cost-entry" type="button" aria-haspopup="dialog"
        aria-label={purchase.label} data-relay-tooltip={purchase.label} onClick={purchase.open}>{payback.value}</button>
        : payback.value}</dd>
    </div>
  </dl>;
}
