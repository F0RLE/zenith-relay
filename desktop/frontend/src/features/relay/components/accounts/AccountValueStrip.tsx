import { useTranslation } from "react-i18next";
import { AccountCardValues } from "@shared/accounts/AccountCardBody";
import { accountUsageHint } from "@shared/accounts/accountEconomics";
import type { AccountSummary } from "@/features/relay/api/types";
import { accountPaybackHint, formatAccountPayback, formatAccountUsageValue, formatRemainingApiEquivalent, remainingValueHint } from "@/features/relay/accountEconomics";
import { useAccountValueProjection } from "@/features/relay/hooks/useAccountValueProjection";

export function AccountValueStrip({ account, quotaSource, editCost }: {
  account: AccountSummary; quotaSource: AccountSummary; editCost: (() => void) | undefined;
}) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage ?? i18n.language;
  const { apiEquivalent, methods, showQuota, purchaseCostMicroUsd, remainingApiEquivalent, payback, approximate } =
    useAccountValueProjection(account, { quotaSource });
  const usageHint = t("accounts.accountValue.usedHint", { count: apiEquivalent.unpricedTokens });
  return <AccountCardValues className="account-value-strip"
    usage={{ label: t("usage.value"), value: formatAccountUsageValue(apiEquivalent, locale), hint: accountUsageHint(usageHint, methods, locale) }}
    remaining={showQuota ? {
      label: t(remainingApiEquivalent && !remainingApiEquivalent.approximate ? "accounts.accountValue.remainingDirect" : "accounts.accountValue.remaining"),
      value: formatRemainingApiEquivalent(remainingApiEquivalent, locale), hint: remainingValueHint(remainingApiEquivalent, locale, t),
    } : undefined}
    paid={payback != null && payback >= 1}
    payback={{ label: t("accounts.accountValue.payback"), value: formatAccountPayback(payback, locale, approximate),
      hint: accountPaybackHint(apiEquivalent, purchaseCostMicroUsd, locale, t) }}
    purchase={purchaseCostMicroUsd == null && editCost ? { label: t("pool.subscriptionCost"), open: editCost } : undefined} />;
}
