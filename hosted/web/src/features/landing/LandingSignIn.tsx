import { useEffect, type Ref } from "react";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { ArrowRight, UserRound } from "@/components/Icons";
import { useSiteTitle } from "@/components/SiteBrand";
import { useLocale } from "@/i18n/LocaleProvider";
import { isPlainNavigationClick } from "../app/browserNavigation";
import { CustomerProviderChoice, useCustomerSignIn, type SignInOptions } from "../public/CustomerSignIn";
import { CustomerEmailForm } from "../public/CustomerEmailForm";
import type { PublicSignIn } from "../public/PublicCustomerAccess";

export const signInPanelId = "landing-sign-in";
export const signInTitleId = "landing-sign-in-title";

export type LandingSignInState = PublicSignIn
  & Pick<SignInOptions, "openKeys" | "initialProblem"> & { backHref?: string };

export function LandingSignIn(entry: LandingSignInState & {
  active: boolean; compact: boolean; titleRef: Ref<HTMLHeadingElement>;
}) {
  const { methods, active, compact, titleRef, backHref, onClose } = entry;
  const { t } = useLocale();
  const { pending, error, email, emailChoice, backFromEmail, intent, signIn } = useCustomerSignIn(entry);
  const nativeEmail = methods.some(method => method.id === "email");
  const busy = pending !== undefined;
  const label = t("customer.signIn");
  useSiteTitle(active ? label : undefined);
  useEffect(() => {
    if (!active || busy) return;
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || event.isComposing || document.querySelector("dialog[open]")) return;
      event.preventDefault();
      if (email) backFromEmail();
      else onClose();
    };
    window.addEventListener("keydown", escape);
    return () => window.removeEventListener("keydown", escape);
  }, [active, busy, email, backFromEmail, onClose]);

  const Heading = backHref ? "h1" : "h2";
  const title = <Heading id={signInTitleId} className="landing-sign-in-title" ref={titleRef} tabIndex={-1} aria-live="polite">
    {label}
  </Heading>;
  const back = <><ArrowRight aria-hidden="true" />{t("landing.signInBack")}</>;
  return <>
    {!compact && title}
    <div className="landing-sign-in-pane">
      <div className="landing-sign-in-content">
        {backHref && !email ? <a href={backHref} className="customer-sign-in-back" aria-disabled={busy || undefined}
          onClick={event => {
            if (busy) { event.preventDefault(); return; }
            if (!isPlainNavigationClick(event)) return;
            event.preventDefault();
            onClose();
          }}>{back}</a>
          : <button type="button" className="customer-sign-in-back" onClick={email ? backFromEmail : onClose} disabled={busy}>{back}</button>}
        {compact && title}
        {email ? <CustomerEmailForm intent={intent} previewEnabled={email.preview === true} />
          : methods.length > 0 ? <div className="landing-sign-in-methods">
          {methods.map(method => method.kind !== "oidc"
            ? <CustomerProviderChoice key={method.id} method={method.kind} busy={busy}
                pending={pending === method.id} externalEmail={nativeEmail && method.id !== "email"}
                buttonRef={method.id === "email" ? emailChoice : undefined} onSelect={() => void signIn(method)} />
            : <button type="button" className="key-button key-primary landing-sign-in-method"
                key={method.id} aria-disabled={busy} aria-busy={pending === method.id} onClick={() => void signIn(method)}>
                <UserRound aria-hidden="true" /><span>{t(pending === method.id ? "unavailable.connecting" : "customer.signInAction")}</span>
                <ArrowRight aria-hidden="true" />
              </button>)}
        </div> : <p className="landing-sign-in-status" role="status">{t("customer.signInUnavailable")}</p>}
        {error && <FailureNotice message={error} />}
      </div>
    </div>
  </>;
}
