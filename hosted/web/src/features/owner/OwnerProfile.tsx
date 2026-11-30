import { useState, type ReactNode } from "react";
import { LogOut } from "../../components/Icons";
import { SignOutDialog } from "../../components/SignOutDialog";
import { useLocale } from "../../i18n/LocaleProvider";
import "./owner-profile.css";

export function OwnerProfile({ signOut, children }: { signOut: () => Promise<void>; children?: ReactNode }) {
  const { t } = useLocale();
  const [confirming, setConfirming] = useState(false);
  return <>
    <header className="page-heading"><h1>{t("nav.profile")}</h1></header>
    <section className="owner-profile" aria-labelledby="owner-profile-security">
      <h2 id="owner-profile-security">{t("ownerTotp.security")}</h2>
      {children ?? <p className="owner-profile-note">{t("owner.profilePreview")}</p>}
      <div className="owner-profile-exit">
        <button type="button" className="button quiet-button" aria-haspopup="dialog" onClick={() => setConfirming(true)}>
          <LogOut aria-hidden="true" />{t("shell.signOut")}
        </button>
      </div>
    </section>
    {confirming && <SignOutDialog area="owner" signOut={signOut} close={() => setConfirming(false)} />}
  </>;
}
