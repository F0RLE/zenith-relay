import { useEffect, useState } from "react";
import { readControlOnce } from "@/api/control";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { openOwnerProfileCabinet } from "@/api/owner/ownerProfile";
import { readOwnerOverview } from "@/api/owner/ownerSession";
import { useLocale } from "@/i18n/LocaleProvider";
import { ownerProfilePath } from "@/features/app/routes";
import { EntryFrame, SessionEntryError } from "@/features/public/EntryFrame";
import "../security/owner-sign-in.css";

async function enter(signal: AbortSignal) {
  const { csrf } = await readOwnerOverview(signal);
  return openOwnerProfileCabinet(csrf, signal);
}

export function OwnerCustomerCabinet() {
  const { t } = useLocale();
  const [failed, setFailed] = useState(false);
  const [conflict, setConflict] = useState(false);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => readControlOnce(enter, outcome => {
    if (outcome === "another_account") setConflict(true);
    else if (outcome === "not_linked") location.replace(ownerProfilePath);
    else if (outcome === "unavailable") setFailed(true);
    else location.replace(outcome === "totp" ? "/login#totp" : "/app/overview");
  }, error => {
    if (!redirectOnOwnerUnauthorized(error)) setFailed(true);
  }), [attempt]);

  if (conflict) return <EntryFrame title={t("nav.customerCabinet")}>
    <section className="owner-login-panel">
      <h1>{t("nav.customerCabinet")}</h1>
      <p className="owner-login-hint">{t("ownerProfile.otherAccount")}</p>
      <a className="key-button key-primary" href="/app/profile#security">{t("ownerProfile.openCurrentAccount")}</a>
    </section>
  </EntryFrame>;
  return failed ? <SessionEntryError title={t("nav.customerCabinet")}
    retry={() => { setFailed(false); setAttempt(value => value + 1); }} /> : null;
}
