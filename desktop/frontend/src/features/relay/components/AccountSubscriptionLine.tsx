import { CalendarDays } from "lucide-react";
import { useTranslation } from "react-i18next";
import { accountMetadataPresentation } from "../accountRoutes";
import type { AccountSummary } from "../api/types";
import { subscriptionExpiryFormatter } from "../hooks/useRelativeTimeClock";
import { formatDetailedRemainingTime } from "../../../../../../shared/frontend/quotaFormatting";

/** One subscription date presentation for Connections and Pool account cards. */
export function AccountSubscriptionLine({ accountId, source, nowMs }: { accountId: string; source: AccountSummary; nowMs: number }) {
  const { t, i18n } = useTranslation();
  const { activeUntilMs } = source.subscription;
  if (activeUntilMs == null) return null;

  const hint = source.id !== accountId ? accountMetadataPresentation(source, "plan", nowMs, t, i18n.language).hint : undefined;
  const expired = activeUntilMs <= nowMs;
  const date = subscriptionExpiryFormatter(i18n.resolvedLanguage ?? i18n.language).format(activeUntilMs);
  const remaining = formatDetailedRemainingTime(activeUntilMs, nowMs, t);

  return <div className={`account-subscription-line${expired ? " expired" : ""}`} data-relay-tooltip={hint} tabIndex={hint ? 0 : undefined}><CalendarDays aria-hidden /><span>{date}</span>{remaining ? <><span className="account-subscription-separator" aria-hidden>·</span><span className="account-subscription-countdown">{remaining}</span></> : null}</div>;
}
