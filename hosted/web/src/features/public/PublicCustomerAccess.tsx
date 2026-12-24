import { useCallback, useEffect, useState, type ReactNode } from "react";
import { observeControl } from "@/api/control";
import { customerReadNeedsSignIn, customerReferral, readCustomer, type CustomerLoginMethod } from "@/api/customer/customer";
import { ArrowRight } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";

export type PublicAccessAction = { kind: "cabinet" } | { kind: "start" | "retry"; run: () => void };
export type PublicSignIn = {
  methods: readonly CustomerLoginMethod[]; invite: string | undefined;
  onClose: () => void;
};

export function PublicAccessButton({ action, className, signInPanel }: {
  action: PublicAccessAction | undefined; className: string; signInPanel?: string;
}) {
  const { t } = useLocale();
  if (!action) return null;
  const label = action.kind === "cabinet" ? "landing.cabinet" : action.kind === "retry" ? "common.retry" : "landing.start";
  const start = action.kind === "start";
  const content = <><span>{t(label)}</span>{start && <ArrowRight aria-hidden="true" />}</>;
  const style = `key-button ${action.kind === "cabinet" ? "key-secondary" : "key-primary"} ${className}`;
  return "run" in action
    ? <button type="button" className={style} onClick={action.run}
        aria-haspopup={action.kind === "start" && !signInPanel ? "dialog" : undefined}
        aria-controls={action.kind === "start" ? signInPanel : undefined}
        title={action.kind === "retry" ? t("unavailable.server") : undefined}>{content}</button>
    : <a className={style} href="/app/overview">{content}</a>;
}

export function PublicCustomerAccess({ methods, localCabinet, enabled = true, children }: {
  methods: readonly CustomerLoginMethod[] | undefined;
  localCabinet: boolean;
  enabled?: boolean;
  children: (action: PublicAccessAction | undefined, signIn: PublicSignIn | undefined, requireSignIn: () => void) => ReactNode;
}) {
  const [session, setSession] = useState<"checking" | "guest" | "customer" | "unavailable">("checking");
  const [open, setOpen] = useState(false);
  const [retry, setRetry] = useState(0);
  const closeSignIn = useCallback(() => setOpen(false), []);
  const available = enabled && (!!methods?.length || localCabinet);
  useEffect(() => {
    if (!available) return;
    return observeControl(readCustomer, () => {
      setSession("customer");
      setOpen(false);
    }, error => setSession(customerReadNeedsSignIn(error) ? "guest" : "unavailable"));
  }, [available, retry]);

  const requireSignIn = () => {
    if (available) { setSession("guest"); setOpen(true); }
  };
  let action: PublicAccessAction | undefined;
  if (session === "customer") action = { kind: "cabinet" };
  if (available && session === "guest") action = { kind: "start", run: requireSignIn };
  if (available && session === "unavailable") action = { kind: "retry", run: () => {
    setSession("checking"); setRetry(value => value + 1);
  } };
  const signIn = available && open ? { methods: methods ?? [], onClose: closeSignIn,
    invite: customerReferral(new URLSearchParams(location.search)) } : undefined;
  return children(action, signIn, requireSignIn);
}
