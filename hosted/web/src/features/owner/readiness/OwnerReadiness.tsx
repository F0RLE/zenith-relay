import { useCallback, useEffect, useRef, useState } from "react";
import { readReadiness } from "@/api/owner/ownerReadiness";
import { ownerLoginHref } from "@/api/owner/ownerNavigation";
import { useLocale } from "@/i18n/LocaleProvider";
import { ReportRefreshButton, ReportStatus, useReportRead } from "@/features/usage/ReportTools";
import { IdentityQualification } from "./IdentityQualification";
import { utcStamp } from "../usage/ownerUsageDisplay";
import "./owner-readiness.css";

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
} as const;

export function OwnerReadiness({ csrf, runtime, onModeChange, url }: {
  csrf: string; runtime: boolean; onModeChange: (mode: keyof typeof modes) => void; url: URL;
}) {
  const { locale, t } = useLocale();
  const [revision, setRevision] = useState(0);
  const refreshRef = useRef<HTMLButtonElement>(null);
  const read = useCallback((signal: AbortSignal) => readReadiness(signal), [revision]);
  const { data, error } = useReportRead(read, ownerLoginHref(url));
  const mode = data?.mode;
  useEffect(() => { if (mode) onModeChange(mode); }, [mode, onModeChange]);
  const loading = !data && !error;
  const refresh = () => setRevision(n => n + 1);
  const time = (ms: number) => new Date(ms).toISOString();
  return <div className="owner-readiness">
    <div className="operations-bar">
      <div className="readiness-bar-info">
        {data && <time dateTime={time(data.observedAt)}>{t("report.asOf", { time: utcStamp(data.observedAt, locale) })}</time>}
      </div>
      <ReportRefreshButton ref={refreshRef} label={t("operations.refresh")} blocked={loading} onRefresh={refresh} />
    </div>
    {!data ? <div className="operations-empty"><ReportStatus error={error} /></div> : <>
      <section className="operation-list" aria-labelledby="service-access">
        <div className="operation-row">
          <h2 id="service-access">{t("readiness.service")}</h2>
          <span className="operation-state" data-state={runtime && data.mode === "qualification" ? "succeeded" : undefined}
            role="status">{t(runtime && data.mode === "qualification" ? "readiness.operating" : modes[data.mode])}</span>
          <IdentityQualification key={data.revision} csrf={csrf} view={data} runtime={runtime} onChange={next => {
            onModeChange(next);
            refreshRef.current?.focus();
            refresh();
          }} />
        </div>
      </section>
      {!runtime && <section className="readiness-checks" aria-labelledby="readiness-checks">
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
      </section>}
    </>}
  </div>;
}
