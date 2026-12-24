import type { ReactNode } from "react";
import { formatSourceAmount, sourceStatsAmounts, sourceStatsStatus } from "@shared/sources/sourceStats";
import { useLocale } from "@/i18n/LocaleProvider";
import type { OwnerSourcePresentation } from "./sourcePresentation";

type Metric = { label: string; value?: ReactNode; hint?: string | undefined };

export function SourceMetricRow({ metrics, stale }: { metrics: readonly Metric[]; stale?: boolean | undefined }) {
  return <dl className="owner-source-values" data-stale={stale || undefined}>
    {metrics.map(({ label, value, hint }) => <div key={label} data-relay-tooltip={hint} tabIndex={hint ? 0 : undefined}>
      <dt>{label}</dt><dd>{value ?? "—"}</dd>
    </div>)}
  </dl>;
}

export function OwnerSourceBody({ source, valuesVisible, costs, models }: {
  source?: OwnerSourcePresentation | undefined; valuesVisible: boolean;
  costs?: ReactNode;
  models?: { count: number | undefined; label: string; hint?: string | undefined; verified?: number };
}) {
  const { t, locale } = useLocale();
  const stats = source?.providerStats;
  const status = stats ? sourceStatsStatus(stats) : undefined;
  const amounts = sourceStatsAmounts(stats);
  const statusKey = { unsupported: "source.status.unsupported", unauthorized: "source.status.unauthorized", rate_limited: "source.status.rateLimited", unavailable: "source.status.unavailable", invalid_response: "source.status.invalidResponse" } as const;
  const balanceKey = { wallet: "source.balance.wallet", key_quota: "source.balance.keyQuota", subscription: "source.balance.subscription" } as const;
  const hint = stats?.stale ? t("source.dataStale") : status && status !== "available" ? t(statusKey[status]) : undefined;
  const values = (field: "balanceMicros" | "spentMicros") => amounts.filter(amount => amount[field] != null && Number.isSafeInteger(amount[field]))
    .map(amount => `${formatSourceAmount(amount[field]!, amount.currency, locale)}${amount.currency === "CREDITS" ? ` ${t("source.credits")}` : ""}`);
  const balance = status === "available" && stats?.balanceUnlimited ? [t("source.unlimited")] : values("balanceMicros");
  const spent = values("spentMicros");
  const modelCount = (models ? models.count : source?.observedCatalog?.models.length)?.toLocaleString(locale);
  const modelLabel = models?.label ?? t("sourceCatalog.providerModels");
  const modelHint = models ? models.hint : modelCount === undefined ? t("sourceCatalog.notRead") : undefined;
  const requestCount = status === "available" ? stats?.requests : undefined;
  const secondMetric: Metric | undefined = models?.verified !== undefined
    ? { label: t("connections.verifiedModels"), value: models.verified.toLocaleString(locale) }
    : requestCount != null && Number.isSafeInteger(requestCount)
      ? { label: t("source.requests"), value: requestCount.toLocaleString(locale) } : undefined;
  return <div className="owner-source-body">
    {valuesVisible && (costs ?? <SourceMetricRow stale={stats?.stale} metrics={
      ([[t(balanceKey[stats?.balanceKind ?? "wallet"]), balance], [t("source.spent"), spent]] as const).map(([label, lines]) =>
        ({ label, hint, value: lines.length ? lines.map(line => <span key={line}>{line}</span>) : undefined }))
    } />)}
    {secondMetric ? <SourceMetricRow metrics={[
      { label: modelLabel, value: modelCount, hint: modelHint }, secondMetric,
    ]} /> : <div className="owner-source-models" data-relay-tooltip={modelHint} tabIndex={modelHint ? 0 : undefined}>
      <span>{modelLabel}</span><strong>{modelCount ?? "—"}</strong>
    </div>}
  </div>;
}
