import { useEffect, useState, type ComponentProps, type ReactNode } from "react";
import { readControlOnce } from "@/api/control";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { readFailure } from "@/features/changeFailure";
import { ControlFailureDetails } from "@/features/ControlFailureDetails";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { readOwnerProfile, saveOwnerName } from "@/api/owner/ownerProfile";
import { KeyRound } from "@/components/Icons";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { WorkspaceTitle } from "@/features/app/WorkspaceTitle";
import { CustomerAccountSettings } from "@/features/public/CustomerAccountControls";
import { ProfileAction, ProfilePanel, ProfileSetting } from "@/features/public/CustomerProfile";
import { OwnerPasskeys } from "../security/OwnerPasskeys";
import { HostedOwnerProfileSessions } from "./OwnerProfileSessions";
import { OwnerTotpSettings } from "../security/OwnerTotpSettings";
import "./owner-profile.css";

type AccountSettings = Omit<ComponentProps<typeof CustomerAccountSettings>, "area">;

export function OwnerProfile({ account, pending, sessions }: {
  account: AccountSettings | undefined; pending?: ReactNode; sessions: ReactNode;
}) {
  const { t } = useLocale();
  return <>
    <header className="page-heading customer-page-heading"><WorkspaceTitle>{t("nav.profile")}</WorkspaceTitle></header>
    <div className="customer-profile"><div className="customer-profile-settings owner-profile-columns">
      <ProfilePanel id="security" title={t("profile.security")}>
        {account ? <CustomerAccountSettings {...account} area="owner" /> : pending}
      </ProfilePanel>
      {sessions}
    </div></div>
  </>;
}

export function HostedOwnerProfile({ csrf, search, signOut }: {
  csrf: string; search: string; signOut: () => Promise<void>;
}) {
  const { t } = useLocale();
  const [profile, setProfile] = useState<Awaited<ReturnType<typeof readOwnerProfile>>>();
  const [failure, setFailure] = useState<{ cause: unknown }>();
  const [keys, setKeys] = useState(false);
  const [revision, setRevision] = useState(0);
  const reload = () => { setProfile(undefined); setFailure(undefined); setRevision(value => value + 1); };
  useEffect(() => readControlOnce(readOwnerProfile, value => { setProfile(value); setFailure(undefined); }, error => {
    if (!redirectOnOwnerUnauthorized(error)) setFailure({ cause: error });
  }), [csrf, revision]);
  const callback = new URLSearchParams(search);
  const account: AccountSettings | undefined = profile && {
    name: profile.name,
    fallbackName: profile.fallbackName,
    saveName: async value => {
      try {
        const name = await saveOwnerName(csrf, value);
        setProfile(current => current && { ...current, name });
      } catch (error) {
        redirectOnOwnerUnauthorized(error);
        throw error;
      }
    },
    linkOptions: {
      scope: "owner", csrf, paused: !profile.linkingOpen,
      methods: [...new Set([...profile.configured, ...profile.linked])].map(kind => ({ id: kind, kind })),
      result: callback.get("login_link"), confirmation: callback.get("link_confirmation"), onChanged: reload,
    },
    access: <ProfileSetting icon={<KeyRound />} label={t("ownerPasskeys.title")}>
      <ProfileAction onClick={() => setKeys(true)}>{t("ownerProfile.manage")}</ProfileAction>
    </ProfileSetting>,
    twoFactor: <OwnerTotpSettings csrf={csrf} initiallyEnabled={profile.twoFactor} />,
    signOut,
  };
  return <>
    <OwnerProfile account={failure ? undefined : account} pending={failure
      ? <FailureNotice message={t(readFailure(failure.cause))} details={<ControlFailureDetails error={failure.cause} />}>
        <button type="button" className="button quiet-button profile-setting-action" onClick={reload}>{t("common.retry")}</button>
      </FailureNotice> : <WorkspacePending />}
      sessions={<HostedOwnerProfileSessions csrf={csrf} />} />
    {keys && <OwnerPasskeys csrf={csrf} onClose={() => setKeys(false)} />}
  </>;
}
