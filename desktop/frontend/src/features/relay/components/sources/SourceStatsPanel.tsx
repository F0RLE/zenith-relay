import { useTranslation } from "react-i18next";
import type { SourceStatsAmount, SourceSummary } from "@/features/relay/api/types";
import { formatApiEquivalent } from "@/features/relay/poolFormatting";
import { formatFullNumber } from "@/features/relay/usageTotals";
import { formatSourceAmount, sourceStatsAmounts, sourceStatsStatus } from "@shared/sources/sourceStats";
import type { SourceStatsState } from "@/features/relay/sourceStatsModel";

type SourceStatMetric = {
  key: string;
  label: string;
  displayValues: string[];
  muted?: boolean;
  hint?: string | undefined;
};

export function SourceStatsPanel({ source, state, connectionCard }: {
  source: SourceSummary;
  state?: SourceStatsState;
  connectionCard?: { financeVisible: boolean };
}) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage ?? i18n.language;
  const stats = state?.stats ?? source.providerStats;
  const amounts = sourceStatsAmounts(stats);
  const status = stats ? sourceStatsStatus(stats) : state?.failed ? "unavailable" : source.refreshState?.balance === "unsupported" ? "unsupported" : undefined;
  const available = stats != null && status === "available";
  const stale = available && (stats?.stale || state?.failed);
  const error = stats?.refreshError ?? state?.error ?? (stale || state?.failed ? "unavailable" : status);
  const formatAmounts = (field: "balanceMicros" | "spentMicros") => amounts
    .filter((amount) => amount[field] != null)
    .map((amount: SourceStatsAmount) => `${formatSourceAmount(amount[field]!, amount.currency, locale)}${amount.currency === "CREDITS" ? ` ${t("providerStats.units")}` : ""}`);
  const balances = formatAmounts("balanceMicros");
  const spending = formatAmounts("spentMicros");
  const balanceNotReported = !state?.loading && (!status || available) && !balances.length && !stats?.balanceUnlimited;
  const balance = available && stats.balanceUnlimited ? [t("providerStats.unlimited")]
    : balances.length ? balances
      : [state?.loading ? t("providerStats.loading")
        : !status || available ? connectionCard ? "—" : t("providerStats.notReported")
          : t(`providerStats.status.${error}`)];
  const balanceMetric: SourceStatMetric = {
    key: "balance",
    label: t(`providerStats.balance.${stats?.balanceKind ?? "wallet"}`),
    displayValues: balance,
    muted: stale || (!balances.length && !stats?.balanceUnlimited),
    hint: stale ? t("providerStats.stale", { reason: t(`providerStats.status.${error}`) })
      : connectionCard && balanceNotReported ? t("providerStats.notReported") : undefined,
  };
  const estimate = !spending.length && (!connectionCard || source.apiEquivalent.pricedTokens > 0);
  const spendingMetric: SourceStatMetric = {
    key: "spend",
    label: t(estimate ? "providerStats.relayEstimate" : "overview.spent"),
    displayValues: spending.length ? spending : [estimate ? formatApiEquivalent(source.apiEquivalent.microUsd, locale) : "—"],
    muted: !spending.length && !estimate,
    hint: estimate ? t("pool.apiEquivalentHint", { count: source.apiEquivalent.unpricedTokens })
      : !spending.length ? t("providerStats.notReported") : undefined,
  };
  const modelMetric: SourceStatMetric = { key: "models", label: t("common.models"), displayValues: [formatFullNumber(source.models.length, locale)] };
  const requests: SourceStatMetric[] = available && stats.requests != null
    ? [{ key: "requests", label: t("usage.requests"), displayValues: [formatFullNumber(stats.requests, locale)] }] : [];
  const metrics = [
    ...(connectionCard?.financeVisible === false ? [] : [balanceMetric, spendingMetric]),
    ...(connectionCard ? [modelMetric, ...requests] : [...requests, modelMetric]),
  ];
  return <div className="source-stats-panel" aria-busy={state?.loading || undefined}>
    <dl className="pool-source-stats">
      {metrics.map(({ key, label, displayValues, muted, hint }) => <div key={key} data-metric={key} data-relay-tooltip={hint}
        tabIndex={connectionCard && hint ? 0 : undefined}>
        <dt>{label}</dt>
        <dd data-muted={muted ? "true" : undefined}>{displayValues.map((displayValue, index) => <span key={index}>{displayValue}</span>)}</dd>
      </div>)}
    </dl>
  </div>;
}
