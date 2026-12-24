import { useMemo } from "react";
import { Activity, TrendingUp, Wallet } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { formatAccountPayback, formatRemainingApiEquivalent, remainingValueDeadlines } from "@/features/relay/accountEconomics";
import { useRelativeTimeClock } from "@shared/hooks/useRelativeTimeClock";
import { formatAccountValueMicroUsd } from "@shared/accounts/accountEconomics";
import type { PoolMember } from "@/features/relay/poolHelpers";
import { formatUsageApiEquivalent } from "@/features/relay/usageFormatting";
import { poolEconomics } from "./poolEconomics";
import { accountMetadataDeadlines } from "@/features/relay/accountRoutes";
import type { AccountSummary } from "@/features/relay/api/types";

export function PoolEconomicsStrip({ members, accounts }: { members: readonly PoolMember[]; accounts: readonly AccountSummary[] }) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage ?? i18n.language;
  const boundaries = useMemo(() => [...accountMetadataDeadlines(accounts),
    ...members.flatMap(member => member.kind === "account" ? remainingValueDeadlines(member.quotaWindowUsage) : [])], [accounts, members]);
  const nowMs = useRelativeTimeClock([], boundaries);
  const economics = useMemo(() => poolEconomics(members, nowMs, accounts), [members, nowMs, accounts]);
  return <div className="pool-economics relay-status-summary" role="group" aria-label={t("pool.economicsLabel")}>
    <div role="group" tabIndex={0} aria-label={t("usage.apiEquivalent")} data-metric="api-used" data-relay-tooltip={t("pool.economicsUsedHint", { count: economics.used.unpricedTokens })}>
      <Activity aria-hidden />
      <strong>{formatUsageApiEquivalent(economics.used, locale, 2)}</strong>
      <span>{t("usage.apiEquivalent")}</span>
    </div>
    <div role="group" tabIndex={0} aria-label={t("pool.remainingValue")} data-metric="api-remaining" data-relay-tooltip={t("pool.economicsRemainingHint", { known: economics.remainingCount, total: economics.remainingTotalCount })}>
      <Wallet aria-hidden />
      <strong>{formatRemainingApiEquivalent(economics.remainingEstimate, locale)}</strong>
      <span>{t("pool.remainingValue")}</span>
    </div>
    <div role="group" tabIndex={0} aria-label={t("pool.totalPayback")} data-metric="payback" data-paid={economics.payback != null && economics.payback >= 1} data-relay-tooltip={`${t("pool.totalPayback")}. ${t("pool.economicsPaybackHint", {
      known: economics.purchaseCount, total: economics.accountCount,
      used: formatAccountValueMicroUsd(economics.recoveredMicroUsd, locale),
      purchase: formatAccountValueMicroUsd(economics.purchaseMicroUsd, locale),
    })}`}>
      <TrendingUp aria-hidden />
      <strong>{formatAccountPayback(economics.payback, locale, economics.paybackApproximate)}</strong>
      <span>{t("accounts.accountValue.payback")}</span>
    </div>
  </div>;
}
