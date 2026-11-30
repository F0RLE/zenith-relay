import type { OverviewActivity, UsageMetrics } from "../../api/usageMetrics";
import { Activity, CreditCard, Database, Gauge } from "../../components/Icons";
import { useFormatters } from "../../i18n/format";
import { useLocale } from "../../i18n/LocaleProvider";
import { localInterval } from "../usage/ReportTools";
import { Chart, type ChartSeries } from "./OverviewChart";
import "./overview-charts.css";

type Bucket = UsageMetrics & { from: number; to: number; interval?: string };
export type UsageChartData = { totals: UsageMetrics; buckets: readonly Bucket[] };
const ratio = (amount: bigint | null | undefined, time: bigint | null | undefined) =>
  amount == null || !time ? null : Number(amount) / Number(time);
const cacheRate = (activity: OverviewActivity | null) => ratio(activity?.cache_read_tokens, activity?.cache_input_tokens);
const speed = (activity: OverviewActivity | null) => perSecond(activity?.generated_tokens, activity?.generation_ms);
const withWait = (activity: OverviewActivity | null) => perSecond(
  activity?.generated_tokens == null ? null : activity.generated_tokens + activity.speed_samples, activity?.elapsed_ms);
function perSecond(tokens: bigint | null | undefined, ms: bigint | null | undefined) {
  return ratio(tokens == null ? null : tokens * 1000n, ms);
}

export function UsageCharts({ data, intervalLink }: { data: UsageChartData; intervalLink?: ((bucket: number) => string) | undefined }) {
  const { t, locale } = useLocale();
  const { formatUsd: money, formatPercent, formatSpeed } = useFormatters();
  const count = (n: number | bigint | null) => n === null ? "—" : n.toLocaleString(locale);
  const totals = data.totals;
  const activity = totals.activity;
  const formatter = new Intl.NumberFormat(locale, { notation: "compact", maximumFractionDigits: 1 });
  const charges = t("overview.apiCharges");
  const buckets = data.buckets.map((b, bucket) => ({ ...b, startMs: b.from, endMs: b.to,
    interval: b.interval ?? localInterval(b.from, b.to, locale, true),
    href: b.requests ? intervalLink?.(bucket) : undefined }));
  const tokenHint = t(totals.partial > 0 ? "overview.tokenCoveragePartial" : "overview.tokenCoverage", {
    tokens: count(totals.tokens), known: count(totals.samples), count: count(totals.requests), partial: count(totals.partial),
  });
  const percent = (v: number | null) => v === null ? "—" : formatPercent(v);
  const toNumber = (n: bigint | null | undefined) => n == null ? null : Number(n);
  const tokenLine = (label: string, tone: string, key: "input_tokens" | "output_tokens" | "cache_write_tokens" | "cache_read_tokens"): ChartSeries<(typeof buckets)[number]> =>
    ({ label, tone, measure: b => toNumber(b.activity?.[key]), exact: b => count(b.activity?.[key] ?? null) });
  const tokenSeries: ChartSeries<(typeof buckets)[number]>[] = [
    tokenLine(t("overview.input"), "input", "input_tokens"),
    tokenLine(t("overview.output"), "output", "output_tokens"),
    tokenLine(t("overview.cacheCreation"), "cache-write", "cache_write_tokens"),
    tokenLine(t("overview.cacheReads"), "cache-read", "cache_read_tokens"),
    { label: t("overview.cacheHits"), tone: "cache-rate", percentage: true,
      measure: b => { const rate = cacheRate(b.activity); return rate === null ? null : rate * 100; } },
  ];
  const timings = { measured: count(activity?.speed_samples ?? 0n), count: count(totals.requests) };
  const tokenLabel = t(activity ? "overview.tokenUsage" : "report.recordedTokens");
  const table = [
    { label: t("common.requests"), value: (b: Bucket) => count(b.requests) },
    { label: tokenLabel, value: (b: Bucket) => count(b.tokens) },
    { label: charges, value: (b: Bucket) => money(b.spend) },
    ...(activity ? [
      { label: t("overview.input"), value: (b: Bucket) => count(b.activity?.input_tokens ?? null) },
      { label: t("overview.output"), value: (b: Bucket) => count(b.activity?.output_tokens ?? null) },
      { label: t("overview.cacheCreation"), value: (b: Bucket) => count(b.activity?.cache_write_tokens ?? null) },
      { label: t("overview.cacheReads"), value: (b: Bucket) => count(b.activity?.cache_read_tokens ?? null) },
      { label: t("overview.cacheHits"), value: (b: Bucket) => percent(cacheRate(b.activity)) },
      { label: t("usage.generationSpeed"), value: (b: Bucket) => formatSpeed(speed(b.activity)) },
      { label: t("overview.speedIncludingWaitTime"), value: (b: Bucket) => formatSpeed(withWait(b.activity)) },
    ] : []),
  ];
  return <>
    <div className="overview-chart-stack">
      <Chart buckets={buckets} icon={Database} label={tokenLabel}
        total={activity && totals.tokens !== null ? formatter.format(totals.tokens) : count(totals.tokens)}
        hint={tokenHint}
        note={activity && <span tabIndex={0} data-relay-tooltip={t("overview.cacheHitsHint")}>
          {t("overview.cacheHitsRate", { rate: percent(cacheRate(activity)) })}
        </span>}
        unit="tokens" tone="tokens" series={activity ? tokenSeries : undefined}
        measure={b => toNumber(b.tokens)} exact={b => count(b.tokens)} />
      {activity && <Chart buckets={buckets} icon={Gauge} label={t("overview.performance")}
        total={formatSpeed(speed(activity))} hint={t("overview.generationHint", timings)}
        unit="tok/s" tone="performance" mode="line" legendLabel={t("overview.performance")} measure={b => speed(b.activity)}
        series={[
          { label: t("usage.generationSpeed"), tone: "speed", measure: b => speed(b.activity) },
          { label: t("usage.includingWaitTime"), tone: "e2e-speed",
            hint: t("overview.totalSpeedHint", timings), measure: b => withWait(b.activity) },
        ]} />}
      <Chart buckets={buckets} icon={CreditCard} label={charges} total={money(totals.spend)}
        unit="USD" tone="cost" measure={b => Number(b.spend) / 1000000} exact={b => money(b.spend)} />
      <Chart buckets={buckets} icon={Activity} label={t("common.requests")} total={count(totals.requests)}
        unit="requests" tone="requests" measure={b => Number(b.requests)} exact={b => count(b.requests)} />
    </div>
    <div className="sr-only"><table><caption>{t("overview.chartData")}</caption>
      <thead><tr><th scope="col">{t("overview.intervalUtc")}</th>
        {table.map(column => <th scope="col" key={column.label}>{column.label}</th>)}</tr></thead>
      <tbody>{buckets.map(b => <tr key={b.from}><th scope="row">{b.interval}</th>
        {table.map(column => <td key={column.label}>{column.value(b)}</td>)}</tr>)}</tbody>
    </table></div>
  </>;
}
