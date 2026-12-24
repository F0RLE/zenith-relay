import { UsageSummaryPanel } from "@shared/usage/UsageSummary";
import { activityRates, type UsageMetrics } from "@/api/usage/usageMetrics";
import { WorkspacePending, WorkspaceRowsPending } from "@/components/WorkspacePending";
import { useFormatters } from "@/i18n/format";
import { useLocale } from "@/i18n/LocaleProvider";

type Count = number | bigint;

const tokenLabels = [
  ["input_tokens", "usage.inputTokens"], ["output_tokens", "usage.outputTokens"],
  ["cache_read_tokens", "usage.cacheRead"], ["cache_write_tokens", "usage.cacheWrite"],
] as const;

type UsageTotals = UsageMetrics & { outcome: { completed: Count; finished: Count } | null };

export function UsageSummary({ totals: data, charge }: { totals: UsageTotals; charge: bigint | null } | {
  loading: true; totals?: never; charge?: never;
}) {
  const { t } = useLocale();
  const { formatInteger, formatUsd, formatCompact, formatPercent, formatSpeed } = useFormatters();
  const outcome = data?.outcome;
  const rates = activityRates(data?.activity ?? null);
  const pending = <i className="workspace-load-mark" />;
  const compact = (value: Count | null | undefined) => value === undefined ? pending : value === null ? "—" : formatCompact(value);
  return <UsageSummaryPanel label={t("usage.usageSummary")} loading={!data}
    requests={{ label: t("common.requests"), value: data ? formatInteger(data.requests) : pending, title: data && t("usage.logicalRequests") }}
    success={{ label: t("usage.successful"),
      value: !data ? pending : outcome?.finished ? formatPercent(Number(outcome.completed) / Number(outcome.finished)) : "—",
      title: outcome ? t("usage.successCount", { success: formatInteger(outcome.completed), finished: formatInteger(outcome.finished) }) : undefined }}
    totalTokens={{ label: t("usage.totalTokens"), value: compact(data?.tokens),
      title: data && (data.partial
        ? t("report.tokenCoverage", { known: formatInteger(data.samples), count: formatInteger(data.requests), partial: formatInteger(data.partial) })
        : t("usage.tokenCoverage", { known: formatInteger(data.samples), total: formatInteger(data.requests) })) }}
    cost={{ label: t("common.charged"), value: data ? formatUsd(charge) : pending,
      title: data && (data.unsettled ? t("usage.awaitingFinalAccountingCount", { count: formatInteger(data.unsettled) })
        : t(charge === null ? "usage.someFinalChargesAreUnavailable" : "usage.postedChargesOnly")) }}
    tokens={tokenLabels.map(([field, label]) =>
      ({ label: t(label), value: data ? compact(data.activity?.[field] ?? null) : pending }))}
    primarySpeed={{ label: t("usage.generationSpeed"), value: data ? formatSpeed(rates.generationSpeed) : pending,
      title: data && t("usage.measuredResponses") }}
    secondarySpeed={{ label: t("usage.includingWaitTime"), value: data ? formatSpeed(rates.speedIncludingWait) : pending,
      title: data && t("usage.includesTimeBeforeTheResponse") }} />;
}

export function UsagePending() {
  const { t } = useLocale();
  return <>
    <WorkspacePending className="sr-only" label={t("report.loadingUsage")} />
    <UsageSummary loading />
    <WorkspaceRowsPending />
  </>;
}
