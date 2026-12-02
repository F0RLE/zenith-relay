import { useEffect, useRef, useState } from "react";
import { ControlError } from "../../api/control";
import { endCustomerSession, readCustomerSessions, type BrowserSession } from "../../api/customerSessions";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";
import "./account-sessions.css";

export function AccountSessions({ csrf, workspace, support }: { csrf: string; workspace: string; support: string | undefined }) {
  const { t, locale } = useLocale();
  const [rows, setRows] = useState<BrowserSession[]>();
  const [target, setTarget] = useState<string>();
  const [revision, setRevision] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<MessageKey>();
  const [ended, setEnded] = useState(false);
  const heading = useRef<HTMLHeadingElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const cancelButton = useRef<HTMLButtonElement>(null);
  const locked = useRef(false);
  const date = new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "medium" });

  const focusHeading = () => heading.current?.focus();
  useEffect(() => {
    const request = new AbortController();
    void readCustomerSessions(request.signal).then(result => {
      if (!request.signal.aborted) setRows(result);
    }).catch(err => {
      if (request.signal.aborted) return;
      if (err instanceof ControlError && err.status === 401) location.replace("/login");
      else setError("unavailable.server");
    });
    return () => request.abort();
  }, [csrf, revision]);
  useEffect(() => {
    if (target) cancelButton.current?.focus();
  }, [target]);

  function cancel() {
    setTarget(undefined);
    requestAnimationFrame(() => trigger.current?.focus());
  }

  async function revoke(id: string) {
    if (locked.current || target !== id) return;
    locked.current = true;
    setBusy(true);
    try {
      if (await endCustomerSession(csrf, id)) {
        setRows(undefined);
        location.replace("/login");
        return;
      }
      setRows(rows => rows?.filter(row => row.id !== id));
      setEnded(true);
    } catch (err) {
      setRows(undefined);
      if (err instanceof ControlError && err.status === 401) location.replace("/login");
      else setError("sessions.unconfirmed");
    } finally {
      setTarget(undefined);
      setBusy(false);
      locked.current = false;
      focusHeading();
    }
  }

  const time = (value: number) => <time dateTime={new Date(value).toISOString()}>{date.format(value)}</time>;
  return <div className="account-sessions" onKeyDown={e => {
    if (e.key === "Escape" && target && !locked.current && !e.defaultPrevented) { e.preventDefault(); cancel(); }
  }}>
    <section className="account-session-panel" aria-labelledby="browser-sessions-title" aria-busy={busy || (!rows && !error)}>
      <h3 id="browser-sessions-title" ref={heading} tabIndex={-1}>{t("sessions.browserSessions")}</h3>
      {!rows && !error && <p role="status">{t("unavailable.connecting")}</p>}
      {error && <div className="account-session-feedback">
        <p role="alert">{t(error)}</p>
        <button className="button" type="button" onClick={() => {
          focusHeading(); setError(undefined); setRevision(n => n + 1);
        }}>{t("sessions.refresh")}</button>
      </div>}
      {rows && <ul>{rows.map(row => <li key={row.id}>
        <div className="account-session-detail">
          <strong data-current={row.current}>{t(row.current ? "sessions.current" : "sessions.browser")}</strong>
          <dl>
            <dt>{t("sessions.signedInAt")}</dt><dd>{time(row.createdAt)}</dd>
            <dt>{t("sessions.lastActivity")}</dt><dd>{time(row.lastSeenAt)}</dd>
          </dl>
        </div>
        {!row.current && <button type="button" className="button" aria-expanded={target === row.id}
          aria-controls={target === row.id ? "session-confirmation" : undefined}
          aria-label={t("sessions.endLabel", { time: date.format(row.createdAt) })}
          disabled={!!target} onClick={e => { trigger.current = e.currentTarget; setEnded(false); setTarget(row.id); }}>
          {t("sessions.end")}
        </button>}
        {target === row.id && <div id="session-confirmation" className="account-session-confirm">
          <p id="session-consequence">{t("sessions.confirmOther")}</p>
          <div>
            <button ref={cancelButton} className="button" type="button" disabled={busy} onClick={cancel}>
              {t("common.cancel")}
            </button>
            <button className="button danger-button" type="button"
              aria-describedby="session-consequence" disabled={busy}
              onClick={e => { if (e.detail <= 1) void revoke(row.id); }}>
              {t("sessions.confirmEnd")}
            </button>
          </div>
        </div>}
      </li>)}</ul>}
      {ended && <p className="account-session-feedback" role="status">{t("sessions.ended")}</p>}
    </section>
    {support && <section className="account-session-panel account-closure" aria-labelledby="account-closure-title">
      <h3 id="account-closure-title">{t("access.close")}</h3>
      <p>{t("access.supportHint")}</p>
      <div className="account-closure-reference"><span>{t("ownerUsage.workspaceId")}</span><code>{workspace}</code></div>
      <a className="button" href={support} rel="noreferrer">{t("public.policy.support")}</a>
    </section>}
  </div>;
}
