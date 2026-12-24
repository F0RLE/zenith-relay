import { useEffect, useRef, useState } from "react";
import { observeControl } from "@/api/control";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { endOwnerProfileSession, readOwnerProfileSessions, type OwnerProfileSession } from "@/api/owner/ownerProfile";
import { Monitor, Smartphone } from "@/components/Icons";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { ControlFailureDetails } from "@/features/ControlFailureDetails";
import { useWorkspaceFeedback, WorkspaceFailure, WorkspaceReadFailure } from "@/features/app/WorkspaceFeedback";
import { changeFailure, readFailure } from "@/features/changeFailure";
import { PaymentHistoryPanel } from "@/features/billing/BillingPanels";

const platforms = { windows: "Windows", mac: "macOS", linux: "Linux", android: "Android", ios: "iOS" };
const browsers = { chrome: "Chrome", edge: "Edge", firefox: "Firefox", safari: "Safari" };

export function OwnerProfileSessions({ sessions, error, retry, end }: {
  sessions: readonly OwnerProfileSession[] | undefined; error: { cause: unknown } | undefined; retry: () => void;
  end: (session: OwnerProfileSession) => Promise<boolean>;
}) {
  const { t, locale } = useLocale();
  const heading = useRef<HTMLHeadingElement>(null);
  const pending = useRef<string | undefined>(undefined);
  const [active, setActive] = useState<string>();
  const [result, setResult] = useState<{ cause: unknown }>();
  const { success } = useWorkspaceFeedback();
  const date = new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" });
  const countries = new Intl.DisplayNames([locale], { type: "region", fallback: "none" });

  async function terminate(session: OwnerProfileSession, button: HTMLButtonElement) {
    if (pending.current || session.current) return;
    const key = `${session.scope}/${session.id}`;
    pending.current = key;
    setActive(key);
    setResult(undefined);
    try {
      const ended = await end(session);
      if (document.activeElement === button || document.activeElement === document.body) heading.current?.focus();
      if (ended) success(t("ownerProfile.ended"));
      else setResult({ cause: undefined });
    } catch (error) {
      if (!redirectOnOwnerUnauthorized(error)) setResult({ cause: error });
    } finally {
      pending.current = undefined;
      setActive(undefined);
    }
  }

  return <PaymentHistoryPanel title={t("ownerProfile.sessions")} Heading="h2"
    className="owner-session-panel" headingRef={heading}>
    {!sessions && !error && <WorkspacePending />}
    {result ? <WorkspaceFailure keep="check" message={t(changeFailure(result.cause, "ownerProfile.endFailed"))}
      cause={result.cause} action={{ label: t("change.check"), run: () => {
        setResult(undefined); retry();
      } }} /> : error && sessions ? <WorkspaceReadFailure message={t(readFailure(error.cause))}
        cause={error.cause} retry={retry} /> : error && <FailureNotice className="owner-session-feedback"
      title={t("ownerProfile.sessionsFailed")} message={t(readFailure(error.cause))}
      details={<ControlFailureDetails error={error.cause} />}>
      <button type="button" className="button quiet-button profile-setting-action" onClick={retry}>{t("common.retry")}</button>
    </FailureNotice>}
    {sessions?.length === 0 && <WorkspaceEmpty compact icon={Monitor} title={t("ownerProfile.noSessions")} />}
    {!!sessions?.length && <ul className="owner-session-list" role="list">
      {sessions.map(session => {
        const { device } = session;
        const platform = device && device.platform !== "unknown" ? platforms[device.platform] : undefined;
        const browser = device && device.browser !== "unknown" ? browsers[device.browser] : undefined;
        const client = device?.client === "desktop" ? "Relay" : browser;
        const name = [client, platform].filter(Boolean).join(" · ") || t("ownerProfile.unknownDevice");
        const country = device?.country ? countries.of(device.country) : undefined;
        const location = [...new Set([device?.city, device?.region, country].filter((place): place is string => !!place))];
        const Icon = device?.platform === "android" || device?.platform === "ios" ? Smartphone : Monitor;
        const scope = t(session.scope === "owner" ? "nav.ownerDashboard" : "nav.customerCabinet");
        const key = `${session.scope}/${session.id}`;
        return <li key={key} className="owner-session-row">
          <Icon aria-hidden="true" />
          <div className="owner-session-details">
            <strong>{name}</strong>
            <span>{[scope, location.length ? location.join(", ") : t("ownerProfile.unknownLocation")].join(" · ")}</span>
            <time dateTime={new Date(session.activeMs).toISOString()}>{date.format(session.activeMs)}</time>
          </div>
          {session.current ? <span className="owner-session-current">{t("ownerProfile.currentSession")}</span>
            : <button className="button quiet-button profile-setting-action" type="button"
                aria-label={t("ownerProfile.endDeviceSession", { device: name })}
                aria-busy={active === key || undefined} disabled={!!error || !!result} aria-disabled={active !== undefined || undefined}
                onClick={event => void terminate(session, event.currentTarget)}>{t("shell.signOut")}</button>}
        </li>;
      })}
    </ul>}
  </PaymentHistoryPanel>;
}

export function HostedOwnerProfileSessions({ csrf }: { csrf: string }) {
  const [sessions, setSessions] = useState<OwnerProfileSession[]>();
  const [error, setError] = useState<{ cause: unknown }>();
  const [revision, setRevision] = useState(0);
  const retry = () => { setSessions(undefined); setError(undefined); setRevision(value => value + 1); };
  useEffect(() => observeControl(readOwnerProfileSessions, values => { setSessions(values); setError(undefined); }, err => {
    if (!redirectOnOwnerUnauthorized(err)) setError({ cause: err });
  }), [revision]);
  return <OwnerProfileSessions sessions={sessions} error={error} retry={retry} end={async session => {
    if (!await endOwnerProfileSession(csrf, session)) return false;
    setSessions(current => current?.filter(entry => entry.id !== session.id || entry.scope !== session.scope));
    setRevision(value => value + 1);
    return true;
  }} />;
}
