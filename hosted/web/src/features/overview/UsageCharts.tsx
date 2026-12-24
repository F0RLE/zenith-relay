import type { ReactNode } from "react";
import type { OverviewFinance } from "@/api/owner/ownerOverview";
import { activityRates, type UsageMetrics } from "@/api/usage/usageMetrics";
import { Activity, CreditCard, Database, Gauge } from "@/components/Icons";
import { useFormatters } from "@/i18n/format";
import { useLocale } from "@/i18n/LocaleProvider";
import { formatMargin } from "@/i18n/values";
import { localInterval } from "../usage/ReportTools";
import { Chart, type ChartSeries } from "./OverviewChart";
import "./overview-charts.css";

type Bucket = UsageMetrics & { from: number; to: number; interval?: string };
export type UsageChartData = { totals: UsageMetrics; buckets: readonly Bucket[] };
export type ProfitChart = { finance: OverviewFinance; action?: ReactNode };
export type UsageIntervalNavigation = { href: (bucket: number) => string; open: (href: string) => void };

export function UsageCharts({ data, intervalNavigation, profit }: {
  data: UsageChartData; intervalNavigation?: UsageIntervalNavigation | undefined; profit?: ProfitChart | undefined;
}) {
  const { t, locale } = useLocale();
  const { formatUsd: money, formatInteger: count, formatCompact, formatPercent, formatSpeed } = useFormatters();
  const totals = data.totals;
  const activity = totals.activity;
  const totalRates = activityRates(activity);
  const totalCacheRate = totalRates.cacheRate;
  const charges = t("overview.apiCharges");
  const buckets = data.buckets.map((b, bucket) => ({ ...b, ...activityRates(b.activity), startMs: b.from, endMs: b.to,
    finance: profit?.finance.rows[bucket] ?? null,
    interval: b.interval ?? localInterval(b.from, b.to, locale, true),
    href: b.requests ? intervalNavigation?.href(bucket) : undefined }));
  type ChartBucket = (typeof buckets)[number];
  const plot = { buckets, openInterval: intervalNavigation?.open };
  const tokenHint = totals.requests ? t(totals.partial > 0 ? "overview.tokenCoveragePartial" : "overview.tokenCoverage", {
    tokens: count(totals.tokens), known: count(totals.samples), count: count(totals.requests), partial: count(totals.partial),
  }) : undefined;
  const percent = (v: number | null) => v === null ? "—" : formatPercent(v);
  const toNumber = (n: bigint | null | undefined) => n == null ? null : Number(n);
  const tokenLine = (label: string, tone: string, key: "input_tokens" | "output_tokens" | "cache_write_tokens" | "cache_read_tokens") => ({
    label, tone, measure: (b: ChartBucket) => toNumber(b.activity?.[key]), exact: (b: ChartBucket) => count(b.activity?.[key] ?? null),
  });
  const tokenLines = [
    tokenLine(t("overview.input"), "input", "input_tokens"),
    tokenLine(t("overview.output"), "output", "output_tokens"),
    tokenLine(t("overview.cacheCreation"), "cache-write", "cache_write_tokens"),
    tokenLine(t("overview.cacheReads"), "cache-read", "cache_read_tokens"),
  ];
  const cacheLabel = t("overview.cacheHits");
  const tokenSeries: ChartSeries<ChartBucket>[] = [
    ...tokenLines,
    { label: cacheLabel, tone: "cache-rate", percentage: true,
      measure: b => b.cacheRate === null ? null : b.cacheRate * 100 },
  ];
  const timings = { measured: count(activity?.speed_samples ?? 0n), count: count(totals.requests) };
  const tokenLabel = t(activity || !totals.requests ? "overview.tokenUsage" : "report.recordedTokens");
  const usd = (value: bigint | null | undefined) => value == null ? null : Number(value) / 1_000_000;
  const result = (value: bigint | null) => value !== null && value > 0n ? `+${money(value)}` : money(value);
  const profitLabel = t("economics.profit");
  const profitAt = (b: ChartBucket) => result(b.finance?.profit ?? null);
  const finances = [
    { label: t("economics.revenue"), tone: "revenue", measure: b => usd(b.finance?.revenue),
      exact: b => money(b.finance?.revenue ?? null) },
    { label: t("economics.expenses"), tone: "expenses", measure: b => usd(b.finance?.expense),
      hint: t(profit?.finance.filtered ? "economics.modelCosts" : "economics.periodCosts"),
      exact: b => money(b.finance?.expense ?? null) },
    { label: t("economics.ratio"), tone: "margin", percentage: true,
      measure: ({ finance: f }) => f && f.revenue > 0n && f.profit !== null ? Number(f.profit) / Number(f.revenue) * 100 : null,
      exact: ({ finance: f }) => f && f.expense !== null ? formatMargin(f.revenue, f.expense, locale, 2) : "—" },
  ] satisfies ChartSeries<ChartBucket>[];
  const table: { label: string; value: (bucket: ChartBucket) => string }[] = [
    { label: t("common.requests"), value: b => count(b.requests) },
    { label: tokenLabel, value: b => count(b.tokens) },
    ...(profit ? [...finances.map(item => ({ label: item.label, value: item.exact })),
      { label: profitLabel, value: profitAt }] : [{ label: charges, value: (b: ChartBucket) => money(b.spend) }]),
    ...(activity ? [
      ...tokenLines.map(({ label, exact: value }) => ({ label, value })),
      { label: cacheLabel, value: (b: ChartBucket) => percent(b.cacheRate) },
    ] : []),
    { label: t("usage.generationSpeed"), value: b => formatSpeed(b.generationSpeed) },
    { label: t("overview.speedIncludingWaitTime"), value: b => formatSpeed(b.speedIncludingWait) },
  ];
  return <>
    <div className="overview-chart-stack">
      <Chart {...plot} icon={Database} label={tokenLabel}
        total={activity && totals.tokens !== null ? formatCompact(totals.tokens) : count(totals.tokens)}
        hint={tokenHint}
        note={totalCacheRate !== null && <span tabIndex={0} data-relay-tooltip={t("overview.cacheHitsHint")}>
          {t("overview.cacheHitsRate", { rate: formatPercent(totalCacheRate) })}
        </span>}
        unit="tokens" tone="tokens" series={activity ? tokenSeries : undefined}
        measure={b => toNumber(b.tokens)} exact={b => count(b.tokens)} />
      <Chart {...plot} icon={Gauge} label={t("overview.performance")}
        total={formatSpeed(totalRates.generationSpeed)} hint={totals.requests ? t("overview.generationHint", timings) : undefined}
        unit="tok/s" tone="performance" mode="line" legendLabel={t("overview.performance")} measure={b => b.generationSpeed}
        series={[
          { label: t("usage.generationSpeed"), tone: "speed", measure: b => b.generationSpeed },
          { label: t("usage.includingWaitTime"), tone: "e2e-speed",
            hint: t("overview.totalSpeedHint", timings), measure: b => b.speedIncludingWait },
        ]} />
      <Chart {...plot} icon={Activity} label={t("common.requests")} total={count(totals.requests)}
        unit="requests" tone="requests" measure={b => Number(b.requests)} exact={b => count(b.requests)} />
      {profit
        ? <Chart {...plot} icon={CreditCard} label={profitLabel} total={result(profit.finance.profit)}
          note={profit.finance.pending && t("economics.unsettled")} action={profit.action}
          unit="USD" tone="profit" mode="line" measure={b => usd(b.finance?.profit)} tooltipResult={profitAt}
          series={finances} legendLabel={profitLabel} />
        : <Chart {...plot} icon={CreditCard} label={charges} total={money(totals.spend)}
          unit="USD" tone="cost" measure={b => usd(b.spend)} exact={b => money(b.spend)} />}
    </div>
    <div className="sr-only"><table><caption>{t("overview.chartData")}</caption>
      <thead><tr><th scope="col">{t("overview.intervalUtc")}</th>
        {table.map(column => <th scope="col" key={column.label}>{column.label}</th>)}</tr></thead>
      <tbody>{buckets.map(b => <tr key={b.from}><th scope="row">{b.interval}</th>
        {table.map(column => <td key={column.label}>{column.value(b)}</td>)}</tr>)}</tbody>
    </table></div>
  </>;
}
