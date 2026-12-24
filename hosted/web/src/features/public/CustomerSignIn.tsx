import { useEffect, useRef, useState, type Ref } from "react";
import { ControlError } from "@/api/control";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { beginCustomer, customerMethodName, type CustomerLoginMethod, type NamedCustomerMethod } from "@/api/customer/customer";
import { Dialog } from "@/components/Dialog";
import { useLocale } from "@/i18n/LocaleProvider";
import { CustomerEmailForm } from "./CustomerEmailForm";
import { CustomerProviderMark } from "./CustomerProviderMark";
import { EntryFrame } from "./EntryFrame";
import "./customer-provider-choice.css";

const signInProblems = {
  denied: "customer.signInFailed",
  cancelled: "customer.signInCancelled",
  browser: "customer.signInBrowser",
  expired: "customer.signInExpired",
  "verification-failed": "customer.signInVerificationFailed",
  "provider-unavailable": "customer.signInProviderUnavailable",
  unavailable: "customer.signInUnconfirmed",
  busy: "customer.rateLimited",
  "registration-closed": "customer.registrationClosed",
} as const;
type SignInProblem = keyof typeof signInProblems;

export function signInProblemAt(fragment: string) {
  return Object.hasOwn(signInProblems, fragment) ? fragment as SignInProblem : undefined;
}

export type SignInOptions = {
  reviewOnly?: boolean; invite?: string | undefined; openKeys?: boolean;
  initialProblem?: SignInProblem | undefined;
};
const focusStart = () => document.querySelector<HTMLButtonElement>("button.landing-dashboard[aria-haspopup='dialog']")?.focus();

export function useCustomerSignIn({
  reviewOnly = false, invite, initialProblem, openKeys = false,
}: SignInOptions) {
  const { t } = useLocale();
  const [problem, setProblem] = useState(initialProblem);
  const [pending, setPending] = useState<string>();
  const [email, setEmail] = useState<CustomerLoginMethod>();
  const emailChoice = useRef<HTMLButtonElement>(null);
  const restoreEmailFocus = useRef(false);
  const running = useRef(false);

  useEffect(() => {
    if (!email && restoreEmailFocus.current) {
      restoreEmailFocus.current = false;
      emailChoice.current?.focus({ preventScroll: true });
    }
  }, [email]);

  function backFromEmail() {
    restoreEmailFocus.current = true;
    setEmail(undefined);
  }

  async function signIn(method: CustomerLoginMethod) {
    if (running.current) return;
    setProblem(undefined);
    if (method.id === "email") { setEmail(method); return; }
    running.current = true;
    setPending(method.id);
    try {
      await beginCustomer(method.id, { reviewOnly, invite, openKeys });
    } catch (error) {
      if (error instanceof ControlError) {
        setProblem(error.status === 429 ? "busy" : error.status >= 500 ? "unavailable" : "denied");
      } else {
        const timeout = error instanceof DOMException && error.name === "TimeoutError";
        setProblem(timeout || error instanceof TypeError ? "unavailable" : "denied");
      }
    } finally {
      running.current = false;
      setPending(undefined);
    }
  }
  return { pending, error: problem && t(signInProblems[problem]), email, emailChoice, backFromEmail, signIn,
    intent: { reviewOnly, invite, openKeys } };
}

export function CustomerProviderChoice({ method, busy, pending, initialFocus, onSelect, externalEmail, buttonRef }: {
  method: NamedCustomerMethod | "email"; busy: boolean; pending: boolean;
  initialFocus?: boolean; externalEmail?: boolean; buttonRef?: Ref<HTMLButtonElement> | undefined; onSelect: () => void;
}) {
  const { t } = useLocale();
  const name = method === "email" ? t(externalEmail ? "customer.emailViaProvider" : "customer.email") : customerMethodName(method);
  const action = method === "email" && !externalEmail ? t("customer.signInEmail") : t("customer.continueWith", { provider: name });
  const connecting = t("unavailable.connecting");
  return <button ref={buttonRef} type="button" className="customer-provider-choice"
    aria-label={pending ? connecting : action}
    aria-disabled={busy} aria-busy={pending} data-initial-focus={initialFocus ? "" : undefined}
    onClick={busy ? undefined : onSelect}>
    <CustomerProviderMark method={method} />
    <span>{pending ? connecting : name}</span>
  </button>;
}

export function CustomerSignIn({ onClose, methods, candidate, ...options }: SignInOptions & {
  methods: readonly CustomerLoginMethod[];
} & ({ onClose: () => void; candidate?: never } | { onClose?: never; candidate: string; reviewOnly: boolean })) {
  const { t } = useLocale();
  const { pending, error, email, emailChoice, backFromEmail, intent, signIn } = useCustomerSignIn(options);
  const nativeEmail = methods.some(method => method.id === "email");
  const title = t(onClose ? "customer.signIn" : candidate ? "customer.review" : "readiness.reviewLink");
  const controls = email ? <>
    <CustomerEmailForm intent={intent} previewEnabled={email.preview === true} />
    <button type="button" className="key-button key-secondary" onClick={backFromEmail}>{t("landing.signInBack")}</button>
  </> : <>
    {error && <FailureNotice message={error} />}
    {methods.length > 0 ? <div className="customer-sign-in-actions">
      {methods.map((method, index) => method.kind !== "oidc"
        ? <CustomerProviderChoice key={method.id} method={method.kind} busy={pending !== undefined}
            pending={pending === method.id} initialFocus={index === 0} onSelect={() => void signIn(method)}
            externalEmail={nativeEmail && method.id !== "email"} buttonRef={method.id === "email" ? emailChoice : undefined} />
        : <button type="button" className="key-button key-primary"
        key={method.id} data-initial-focus={index === 0 ? "" : undefined}
        aria-disabled={pending !== undefined} aria-busy={pending === method.id} onClick={() => void signIn(method)}>
        {t(pending === method.id ? "unavailable.connecting" : onClose ? "customer.signInAction" : "customer.continue")}
      </button>)}
    </div> : <p role="status">{t("customer.signInUnavailable")}</p>}
  </>;
  return onClose ? <Dialog title={title} onClose={onClose} dismissible={!pending}
    className="customer-sign-in-dialog" focusFallback={focusStart}>
    {controls}
  </Dialog> : <EntryFrame title={title}>
    <div className="customer-review-entry">
      <h1>{title}</h1>
      {candidate && <><p>{t("customer.shareReview")}</p><code className="entry-review-id">{candidate}</code></>}
      {controls}
    </div>
  </EntryFrame>;
}
