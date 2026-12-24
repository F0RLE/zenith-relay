import { AccountTokenLine } from "@shared/accounts/AccountCardBody";
import { useRelativeTimeClock } from "@shared/hooks/useRelativeTimeClock";
import { useTranslation } from "react-i18next";
import type { AccountSummary } from "@/features/relay/api/types";
import { accountTimestampFormatter, validAccountTimestamp } from "@shared/accounts/accountSubscription";
import { formatDetailedRemainingTime } from "@shared/quota/quotaFormatting";

/** Informational only: reaching expiry never changes the account or its tokens. */
export function AccountTokenExpiry({ account }: { account: AccountSummary }) {
  const { t, i18n } = useTranslation();
  const nowMs = useRelativeTimeClock([!account.recoveryRequired ? account.credentialDiagnostics?.expiresAtMs : null]);
  if (!account.credentialDiagnostics || account.recoveryRequired) return null;

  const { expiresAtMs: expiry, status, hasRefreshToken, recovery } = account.credentialDiagnostics;
  const known = validAccountTimestamp(expiry);
  const renewing = status === "pending";
  const renewable = hasRefreshToken && recovery !== "sign_in" && account.authState.state === "active";
  const remaining = renewing ? t("accounts.tokenExpiry.renewing")
    : !known ? "—"
    : expiry > nowMs ? formatDetailedRemainingTime(expiry, nowMs, t)
    : recovery === "retry_later" ? t("accounts.tokenExpiry.retry")
    : renewable ? t("accounts.tokenExpiry.renewable") : t("accounts.tokenExpiry.expired");
  const label = t("accounts.tokenExpiry.label", { remaining });
  const hint = known
    ? t("accounts.tokenExpiry.expires", {
      date: accountTimestampFormatter(i18n.resolvedLanguage ?? i18n.language).format(expiry),
    })
    : t("accounts.tokenExpiry.unknown");

  return <AccountTokenLine className="account-token-expiry" label={label} hint={hint} remaining={remaining}
    renewing={renewing} retry={recovery === "retry_later"} />;
}
