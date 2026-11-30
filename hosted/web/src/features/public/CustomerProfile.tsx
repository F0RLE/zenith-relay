import type { ComponentProps, ReactNode } from "react";
import { useLocale } from "../../i18n/LocaleProvider";
import type { CustomerProfileSection } from "../app/routes";
import "./customer-profile.css";

export function CustomerProfile({ notices, balance, referrals, account, sessions }: {
  notices?: ReactNode;
  balance: ReactNode;
  referrals: ReactNode;
  account: ReactNode;
  sessions?: ReactNode;
}) {
  const { t } = useLocale();
  return <>
    <header className="page-heading customer-page-heading"><h1>{t("profile.title")}</h1></header>
    {notices}
    <div className="customer-profile">
      <ProfileSection id="balance" title={t("nav.balance")}>{balance}</ProfileSection>
      <div className="customer-profile-settings">
        <ProfileSection id="referrals" title={t("profile.referrals")}>{referrals}</ProfileSection>
        <section className="customer-profile-section" id="security" aria-labelledby="profile-account-heading" tabIndex={-1}>
          <div className="profile-security-panel">
            <h2 className="profile-account-heading" id="profile-account-heading">{t("profile.security")}</h2>
            {account}
          </div>
        </section>
      </div>
      {sessions}
    </div>
  </>;
}

export function ProfileSetting({ icon, label, identity, children }: {
  icon: ReactNode; label: ReactNode; identity?: boolean; children?: ReactNode;
}) {
  return <div className={identity ? "profile-setting-row profile-setting-identity" : "profile-setting-row"}>
    <span className="profile-setting-icon" aria-hidden="true">{icon}</span>
    <div className="profile-setting-label">{label}</div>
    {children}
  </div>;
}

export function ProfileAction(props: Omit<ComponentProps<"button">, "type" | "className" | "aria-haspopup">) {
  return <button {...props} type="button" className="button quiet-button profile-setting-action" aria-haspopup="dialog" />;
}

function ProfileSection({ id, title, children }: { id: CustomerProfileSection; title: string; children: ReactNode }) {
  const label = `${id}-section-title`;
  return <section className="customer-profile-section" id={id} aria-labelledby={label} tabIndex={-1}>
    <h2 className="sr-only" id={label}>{title}</h2>
    {children}
  </section>;
}
