import { useCallback, useEffect, useRef, useState } from "react";
import { readReadiness } from "../../api/ownerReadiness";
import { ownerLoginHref } from "../../api/ownerUsage";
import { useLocale } from "../../i18n/LocaleProvider";
import { ReportRefreshButton, ReportStatus, useReportRead } from "../usage/ReportTools";
import { IdentityQualification } from "./IdentityQualification";
import { utcStamp } from "./ownerUsageDisplay";
import "./owner-operations.css";

const modes = { setup: "readiness.mode.setup", qualification: "readiness.mode.qualification",
  maintenance: "readiness.mode.maintenance" } as const;
const labels = {
  database: "database", owner: "owner", test_access: "testAccess", public_entry: "publicEntry",
  capacity: "capacity", payments: "payments", protection: "protection", recovery: "recovery", funded_journey: "fundedJourney",
} as const;
const reasons = {
  schema_matches: "schemaMatches", owner_session_verified: "ownerSessionVerified", identity_missing: "identityMissing",
  test_access_needed: "testAccessNeeded", test_access_expired: "testAccessExpired", test_access_approved: "testAccessApproved",
  public_https_missing: "publicHttpsMissing", edge_unverified: "edgeUnverified", offer_needed: "offerNeeded",
  test_offer_only: "testOfferOnly", merchant_needed: "merchantNeeded", sandbox_only: "sandboxOnly",
  limits_unverified: "limitsUnverified", restore_unverified: "restoreUnverified", journey_unverified: "journeyUnverified",
} as const;
const actions = {
  capacity: ["/admin/pools", "nav.pool"],
  payments: ["/admin/payment-methods", "paymentBuilder.title"],
  recovery: ["/admin/operations", "operations.title"],
} as const;

export function OwnerReadiness({ csrf, onModeChange }: { csrf: string; onModeChange: (mode: keyof typeof modes) => void }) {
  const { locale, t } = useLocale();
  const [revision, setRevision] = useState(0);
  const refreshRef = useRef<HTMLButtonElement>(null);
  const read = useCallback((signal: AbortSignal) => readReadiness(signal), [revision]);
  const { data, error } = useReportRead(read, ownerLoginHref(location));
  const mode = data?.mode;
  useEffect(() => { if (mode) onModeChange(mode); }, [mode, onModeChange]);
  const loading = !data && !error;
  const refresh = () => setRevision(n => n + 1);
  const time = (ms: number) => new Date(ms).toISOString();
  return <div className="owner-operations owner-readiness">
    <div className="operations-bar">
      <div className="readiness-bar-info">
        <a href="/admin/operations">{t("operations.title")}</a>
        {data && <time dateTime={time(data.observedAt)}>{t("report.asOf", { time: utcStamp(data.observedAt, locale) })}</time>}
      </div>
      <ReportRefreshButton ref={refreshRef} label={t("operations.refresh")} blocked={loading} onRefresh={refresh} />
    </div>
    {!data ? <div className="operations-empty"><ReportStatus error={error} /></div> : <>
      <section className="operation-list" aria-labelledby="service-access">
        <div className="operation-row">
          <h2 id="service-access">{t("readiness.service")}</h2>
          <span className="operation-state" role="status">{t(modes[data.mode])}</span>
          <p className="operation-meta">{t(data.mode === "setup" ? "owner.closedMode"
            : data.mode === "qualification" ? "customer.restricted" : "customer.paused")}</p>
          <IdentityQualification csrf={csrf} view={data} onChange={next => {
            onModeChange(next);
            refreshRef.current?.focus();
            refresh();
          }} />
        </div>
      </section>
      <section className="readiness-checks" aria-labelledby="readiness-checks">
        <h2 id="readiness-checks">{t("readiness.checklist")}</h2>
        <ul className="operation-list">
          {data.items.map(item => {
            const action = item.reason === "test_access_needed" ? ["/login?review=1", "readiness.reviewLink"] as const
              : Object.hasOwn(actions, item.id) ? actions[item.id as keyof typeof actions] : undefined;
            return <li key={item.id} className="operation-row">
              <strong>{t(`readiness.check.${labels[item.id]}`)}</strong>
              <span className="operation-state" data-state={item.state === "passed" ? "succeeded" : item.state === "expired" ? "stale" : undefined}>
                {t(`readiness.status.${item.state === "not_configured" ? "notConfigured" : item.state}`)}</span>
              <div className="operation-meta">
                <span>{t(`readiness.reason.${reasons[item.reason]}`, { version: data.schemaVersion })}</span>
                {item.validUntil !== undefined && <time dateTime={time(item.validUntil)}>
                  {t("readiness.scopeUntil", { time: utcStamp(item.validUntil, locale) })}</time>}
                {action && <a href={action[0]}>{t(action[1])}</a>}
              </div>
            </li>;
          })}
        </ul>
      </section>
    </>}
  </div>;
}
