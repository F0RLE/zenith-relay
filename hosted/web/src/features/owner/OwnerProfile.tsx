import { useState, type ReactNode } from "react";
import { ChevronRight, LogOut } from "../../components/Icons";
import { SignOutDialog } from "../../components/SignOutDialog";
import { useLocale } from "../../i18n/LocaleProvider";
import { ownerServicePages } from "../app/routes";
import "./owner-profile.css";

export function OwnerProfile({ signOut, showServicePages, children }: {
  signOut: () => Promise<void>; showServicePages?: boolean; children?: ReactNode;
}) {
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
    {showServicePages && <section className="owner-profile" aria-labelledby="owner-profile-service">
      <h2 id="owner-profile-service">{t("owner.serviceManagement")}</h2>
      <ul className="owner-profile-links">
        {ownerServicePages.map(({ id, href, name }) => <li key={id}>
          <a href={href}><span>{t(name)}</span><ChevronRight aria-hidden="true" /></a>
        </li>)}
      </ul>
    </section>}
    {confirming && <SignOutDialog area="owner" signOut={signOut} close={() => setConfirming(false)} />}
  </>;
}
