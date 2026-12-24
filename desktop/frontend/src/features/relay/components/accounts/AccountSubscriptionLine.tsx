import { Calendar } from "@shared/ui/Icons";
import { useRelativeTimeClock } from "@shared/hooks/useRelativeTimeClock";
import { useTranslation } from "react-i18next";
import { accountMetadataPresentation } from "@/features/relay/accountRoutes";
import type { AccountSummary } from "@/features/relay/api/types";
import { accountTimestampFormatter, validAccountTimestamp } from "@shared/accounts/accountSubscription";
import { formatDetailedRemainingTime } from "@shared/quota/quotaFormatting";

/** One subscription date presentation for Connections and Pool account cards. */
export function AccountSubscriptionLine({ accountId, source, nowMs: observedNow }: { accountId: string; source: AccountSummary; nowMs: number }) {
  const { t, i18n } = useTranslation();
  const { activeUntilMs } = source.subscription;
  const nowMs = useRelativeTimeClock([activeUntilMs]);
  if (!validAccountTimestamp(activeUntilMs)) return null;

  const hint = source.id !== accountId ? accountMetadataPresentation(source, "plan", observedNow, t, i18n.language).hint : undefined;
  const expired = activeUntilMs <= nowMs;
  const date = accountTimestampFormatter(i18n.resolvedLanguage ?? i18n.language).format(activeUntilMs);
  const remaining = formatDetailedRemainingTime(activeUntilMs, nowMs, t);

  return <div className={`account-subscription-line${expired ? " expired" : ""}`} data-relay-tooltip={hint} tabIndex={hint ? 0 : undefined}><Calendar /><span>{date}</span>{remaining ? <><span className="account-subscription-separator" aria-hidden>·</span><span className="account-subscription-countdown">{remaining}</span></> : null}</div>;
}
