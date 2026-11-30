import { useCallback, useEffect, useState, type ReactNode } from "react";
import { ControlError, observeControl } from "../../api/control";
import { readCustomer, type CustomerLoginMethod } from "../../api/customer";
import { ArrowRight } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";

export type PublicAccessAction = { kind: "cabinet" | "preview" } | { kind: "start" | "retry"; run: () => void };
export type PublicSignIn = {
  methods: readonly CustomerLoginMethod[]; invite: string | undefined; referralsEnabled: boolean; open: boolean; onClose: () => void;
};

export function PublicAccessButton({ action, className, signInPanel }: {
  action: PublicAccessAction | undefined; className: string; signInPanel?: string;
}) {
  const { t } = useLocale();
  if (!action) return null;
  const label = action.kind === "cabinet" ? "landing.cabinet" : action.kind === "retry" ? "common.retry" : "landing.start";
  const start = action.kind === "start" || action.kind === "preview";
  const content = <><span>{t(label)}</span>{start && <ArrowRight aria-hidden="true" />}</>;
  const style = `key-button ${action.kind === "cabinet" ? "key-secondary" : "key-primary"} ${className}`;
  return "run" in action
    ? <button type="button" className={style} onClick={action.run}
        aria-haspopup={action.kind === "start" && !signInPanel ? "dialog" : undefined}
        aria-controls={action.kind === "start" ? signInPanel : undefined}
        title={action.kind === "retry" ? t("unavailable.server") : undefined}>{content}</button>
    : <a className={style} href="/app/overview">{content}</a>;
}

export function PublicCustomerAccess({ methods, referralsEnabled, children }: {
  methods: readonly CustomerLoginMethod[] | undefined;
  referralsEnabled: boolean;
  children: (action: PublicAccessAction | undefined, signIn: PublicSignIn | undefined, requireSignIn: () => void) => ReactNode;
}) {
  const [session, setSession] = useState<"checking" | "guest" | "customer" | "unavailable">("checking");
  const [open, setOpen] = useState(false);
  const [retry, setRetry] = useState(0);
  const closeSignIn = useCallback(() => setOpen(false), []);
  useEffect(() => {
    if (!methods) return;
    const request = new AbortController();
    const stop = observeControl(() => readCustomer(request.signal), () => {
      setSession("customer");
      setOpen(false);
    }, error => setSession(error instanceof ControlError && error.status === 401 ? "guest" : "unavailable"));
    return () => { stop(); request.abort(); };
  }, [methods, retry]);

  const requireSignIn = () => { setSession("guest"); setOpen(true); };
  let action: PublicAccessAction | undefined;
  if (methods && session === "customer") action = { kind: "cabinet" };
  if (methods && session === "guest") action = { kind: "start", run: requireSignIn };
  if (methods && session === "unavailable") action = { kind: "retry", run: () => {
    setSession("checking"); setRetry(value => value + 1);
  } };
  const signIn = methods ? { methods, open, onClose: closeSignIn, referralsEnabled,
    invite: new URLSearchParams(location.search).get("ref") ?? undefined } : undefined;
  return children(action, signIn, requireSignIn);
}
