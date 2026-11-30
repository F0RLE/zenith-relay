import { useEffect, type Ref } from "react";
import { ArrowRight, UserRound } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import { CustomerInviteField, CustomerProviderChoice, useCustomerSignIn } from "../public/CustomerSignIn";
import type { PublicSignIn } from "../public/PublicCustomerAccess";

export const signInPanelId = "landing-sign-in";
export const signInTitleId = "landing-sign-in-title";

export function LandingSignIn({ methods, invite, referralsEnabled, open, onClose, compact, titleRef }: PublicSignIn & {
  compact: boolean; titleRef: Ref<HTMLHeadingElement>;
}) {
  const { t } = useLocale();
  const { pending, error, signIn, clearProblem, inviteField } = useCustomerSignIn({ invite, referralsEnabled });
  const busy = pending !== undefined;
  useEffect(() => {
    if (!open) {
      clearProblem();
      return;
    }
    if (busy) return;
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || event.isComposing) return;
      event.preventDefault();
      onClose();
    };
    window.addEventListener("keydown", escape);
    return () => window.removeEventListener("keydown", escape);
  }, [open, busy, onClose, clearProblem]);

  const title = <h2 id={signInTitleId} className="landing-sign-in-title" ref={titleRef} tabIndex={-1}>
    {t(compact ? "landing.signInPrompt" : "customer.signIn")}
  </h2>;
  return <div id={signInPanelId} className="landing-sign-in" inert={!open} aria-hidden={!open || undefined}>
    {!compact && title}
    <div className="landing-sign-in-pane">
      <div className="landing-sign-in-content">
        <button type="button" className="landing-sign-in-back" onClick={onClose} disabled={busy}>
          <ArrowRight aria-hidden="true" />{t("landing.signInBack")}
        </button>
        {compact && title}
        <div className="landing-sign-in-methods">
          {methods.map(({ id, kind }) => kind !== "oidc"
            ? <CustomerProviderChoice key={id} method={kind} busy={busy}
                pending={pending === id} onSelect={() => void signIn(id)} />
            : <button type="button" className="key-button key-primary landing-sign-in-method"
                key={id} aria-disabled={busy} aria-busy={pending === id} onClick={() => void signIn(id)}>
                <UserRound aria-hidden="true" /><span>{t(pending === id ? "unavailable.connecting" : "customer.signInAction")}</span>
                <ArrowRight aria-hidden="true" />
              </button>)}
        </div>
        {inviteField && <CustomerInviteField {...inviteField} />}
        {error && <p role="alert">{error}</p>}
      </div>
    </div>
  </div>;
}
