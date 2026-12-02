import { useCallback, useId, useRef, useState, type RefObject } from "react";
import { ControlError, uuidText } from "../../api/control";
import { beginCustomer, customerMethodName, type CustomerLoginMethod, type NamedCustomerMethod } from "../../api/customer";
import { Dialog } from "../../components/Dialog";
import { Mail } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import googleMark from "./google-sign-in.svg";
import telegramMark from "./telegram-sign-in.svg";
import "./customer-provider-choice.css";

type SignInProblem = "denied" | "unavailable" | "busy";
type SignInOptions = {
  reviewOnly?: boolean; referralsEnabled?: boolean; invite?: string | undefined; initialProblem?: SignInProblem | undefined;
  openKeys?: boolean;
};
const focusStart = () => document.querySelector<HTMLButtonElement>("button.landing-dashboard[aria-haspopup='dialog']")?.focus();

function inviteCode(value: string | undefined) {
  const code = value?.trim().toLowerCase();
  return code && uuidText.test(code) ? code : undefined;
}

export function useCustomerSignIn({ reviewOnly = false, referralsEnabled = false, invite, initialProblem, openKeys }: SignInOptions) {
  const { t } = useLocale();
  const [problem, setProblem] = useState(initialProblem);
  const [pending, setPending] = useState<string>();
  const [invalidInvite, setInvalidInvite] = useState(false);
  const running = useRef(false);
  const inviteInput = useRef<HTMLInputElement>(null);
  const clearProblem = useCallback(() => setProblem(undefined), []);
  const linkedCode = reviewOnly ? undefined : inviteCode(invite);
  const manualInvite = referralsEnabled && !reviewOnly && !linkedCode;

  async function signIn(provider: string) {
    if (running.current) return;
    const input = inviteInput.current;
    const typed = manualInvite ? (input?.value.trim() ?? "") : "";
    const manualCode = inviteCode(typed);
    if (typed && !manualCode) {
      const disclosure = input?.closest("details");
      if (disclosure) disclosure.open = true;
      setInvalidInvite(true);
      input?.focus();
      return;
    }
    running.current = true;
    setPending(provider);
    setProblem(undefined);
    try {
      await beginCustomer(provider, reviewOnly, linkedCode ?? manualCode, openKeys);
    } catch (error) {
      setProblem(error instanceof ControlError && error.status === 429 ? "busy" : "unavailable");
    } finally {
      running.current = false;
      setPending(undefined);
    }
  }
  const error = problem && t(problem === "denied" ? "customer.notApproved"
    : problem === "busy" ? "customer.rateLimited" : "unavailable.server");
  const inviteField = manualInvite ? {
    input: inviteInput, invalid: invalidInvite, busy: pending !== undefined, onEdit: () => setInvalidInvite(false),
  } : undefined;
  return { pending, error, signIn, clearProblem, inviteField };
}

export function CustomerInviteField({ input, invalid, busy, onEdit }: {
  input: RefObject<HTMLInputElement | null>; invalid: boolean; busy: boolean; onEdit: () => void;
}) {
  const { t } = useLocale();
  const message = useId();
  return <details className="customer-invite-code">
    <summary>{t("customer.inviteAtSignIn")}</summary>
    <input ref={input} type="text" dir="ltr" maxLength={64} autoComplete="off" spellCheck={false}
      autoCapitalize="none" disabled={busy} aria-label={t("customer.inviteCode")}
      aria-invalid={invalid || undefined} aria-describedby={invalid ? message : undefined} onChange={onEdit} />
    {invalid && <p id={message} role="alert">{t("customer.invalidInviteCode")}</p>}
  </details>;
}

const providerMark = { google: googleMark, telegram: telegramMark };

export function CustomerProviderChoice({ method, busy, pending, initialFocus, onSelect }: {
  method: NamedCustomerMethod | "email"; busy: boolean; pending: boolean;
  initialFocus?: boolean; onSelect: () => void;
}) {
  const { t } = useLocale();
  const name = method === "email" ? t("customer.email") : customerMethodName(method);
  const action = method === "email" ? t("customer.signInEmail") : t("customer.continueWith", { provider: name });
  const connecting = t("unavailable.connecting");
  return <button type="button" className="customer-provider-choice"
    aria-label={pending ? connecting : action}
    aria-disabled={busy} aria-busy={pending} data-initial-focus={initialFocus ? "" : undefined}
    onClick={busy ? undefined : onSelect}>
    {method === "email" ? <Mail /> : <img src={providerMark[method]} alt="" width="20" height="20" />}
    <span>{pending ? connecting : name}</span>
  </button>;
}

export function CustomerSignIn({ onClose, methods, ...options }: SignInOptions & {
  methods: readonly CustomerLoginMethod[]; onClose?: () => void;
}) {
  const { t } = useLocale();
  const { pending, error, signIn, inviteField } = useCustomerSignIn(options);
  const controls = <>
    {error && <p role="alert">{error}</p>}
    <div className="customer-sign-in-actions">
      {methods.map(({ id, kind }, index) => kind !== "oidc"
        ? <CustomerProviderChoice key={id} method={kind} busy={pending !== undefined}
            pending={pending === id} initialFocus={index === 0} onSelect={() => void signIn(id)} />
        : <button type="button" className="key-button key-primary"
        key={id} data-initial-focus={index === 0 ? "" : undefined}
        aria-disabled={pending !== undefined} aria-busy={pending === id} onClick={() => void signIn(id)}>
        {t(pending === id ? "unavailable.connecting" : onClose ? "customer.signInAction" : "customer.continue")}
      </button>)}
    </div>
    {inviteField && <CustomerInviteField {...inviteField} />}
  </>;
  return onClose ? <Dialog title={t("customer.signIn")} onClose={onClose} dismissible={!pending}
    className="customer-sign-in-dialog" focusFallback={focusStart}>{controls}</Dialog> : controls;
}
