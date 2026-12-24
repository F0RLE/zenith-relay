import { memo, useMemo, type ReactNode } from "react";
import { Activity, CreditCard, Database, Gauge } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { OverviewChart, OverviewChartGroup, OverviewPlaceholder } from "@shared/usage/OverviewChart";
import { formatApproximateUsd, formatScaledUsd, pricedUsd } from "@shared/formatting/currencyFormatting";
import { formatCompactPercent, formatNumber } from "@shared/formatting/numberFormatting";
import { averageSpeed, formatTokenSpeed, outputSpeed } from "@/features/relay/usageSpeed";
import { cacheHitRate, formatCompactNumber, formatFullNumber } from "@/features/relay/usageTotals";
import { fillBuckets, type Analytics, type WindowBucket } from "./overviewAnalyticsModel";
import { OverviewTooltip } from "./OverviewTooltip";

type ChartSeries = { tone: string; label: string; values: (number | null)[]; hint?: string; percentage?: boolean };

export function OverviewAnalyticsPanel({ header, loading, hasData, message, children }: {
  header?: ReactNode;
  loading: boolean;
  hasData: boolean;
  message?: ReactNode;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  return <section className={`overview-analytics ${hasData ? "has-data" : ""}`} aria-label={t("overview.analytics")} aria-busy={loading}>
    {header}
    {message}
    <OverviewChartGroup>{children && <div className="overview-chart-stack">{children}</div>}</OverviewChartGroup>
  </section>;
}

function AnalyticsPanel({ windows, analytics, loading, error, capacity }: {
  windows: WindowBucket[];
  analytics: Analytics | null;
  loading: boolean;
  error: boolean;
  capacity?: ReactNode;
}) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage ?? i18n.language;
  const buckets = useMemo(() => analytics ? fillBuckets(windows, analytics.buckets) : [], [analytics, windows]);
  const formatSpeed = (value: number | null) => formatTokenSpeed(value, locale, t("usage.tokensPerSecondUnit"));
  const totals = analytics?.totals;
  const empty = totals?.requests === 0;
  return <OverviewAnalyticsPanel loading={loading} hasData={totals !== undefined}
    message={error ? <FailureNotice message={t("overview.analyticsUnavailable")} />
      : empty ? <p className="overview-no-requests" role="status"><Activity aria-hidden />{t("overview.noRequests")}</p> : null}>
    {totals && !empty ? <>
      <TokenUsageTrend windows={windows} totalTokens={totals.totalTokens}
        cacheRates={{ points: buckets.map(cacheHitRate), average: cacheHitRate(totals) }}
        tokenSeries={[
          { label: t("overview.tokenTrend.input"), tone: "input", values: buckets.map(b => b.requests > 0 || b.inputTokens > 0 ? b.inputTokens : null) },
          { label: t("overview.tokenTrend.output"), tone: "output", values: buckets.map(b => b.requests > 0 || b.outputTokens > 0 ? b.outputTokens : null) },
          { label: t("overview.tokenTrend.cacheWrite"), tone: "cache-write", values: buckets.map(b => b.cacheWriteInputSamples ? b.cacheWriteInputTokens ?? 0 : null) },
          { label: t("overview.tokenTrend.cacheRead"), tone: "cache-read", values: buckets.map(b => b.cachedInputSamples ? b.cachedInputTokens : null) },
        ]} />
      <DesktopChart icon={<Gauge aria-hidden />} title={t("overview.performance")}
        summary={formatSpeed(averageSpeed(totals))}
        summaryHint={t("usage.averageSpeedHint")} windows={windows} unit="tok/s" tone="performance"
        series={[
          { tone: "e2e-speed", label: t("usage.averageSpeed"), hint: t("usage.averageSpeedHint"), values: buckets.map(averageSpeed) },
          { tone: "speed", label: t("usage.outputSpeed"), hint: t("usage.outputSpeedHint"), values: buckets.map(outputSpeed) },
        ]}
        formatValue={formatSpeed} formatAxis={value => formatNumber(value, locale, { maximumFractionDigits: 2 })} />
      <DesktopChart icon={<Activity aria-hidden />} title={t("usage.requests")}
        summary={formatCompactNumber(totals.requests, locale)} windows={windows} bars unit="requests" tone="requests"
        seriesValues={buckets.map(b => b.requests || null)}
        formatValue={value => formatFullNumber(value, locale)} formatAxis={value => formatCompactNumber(value, locale)} />
      <DesktopChart icon={<CreditCard aria-hidden />} title={t("usage.apiEquivalent")}
        summary={formatApproximateUsd(pricedUsd(totals.apiEquivalent), locale)} windows={windows} bars unit="USD" tone="cost"
        seriesValues={buckets.map(b => pricedUsd(b.apiEquivalent))}
        formatValue={value => formatApproximateUsd(value, locale)} formatAxis={value => formatScaledUsd(value, locale)} />
    </> : !totals && loading && !error && ["tokens", "performance", "requests", "cost"].map(tone =>
      <OverviewPlaceholder key={tone} tone={tone} />)}
    {capacity}
  </OverviewAnalyticsPanel>;
}

export default memo(AnalyticsPanel);

export function TokenUsageTrend({ tokenSeries, totalTokens, windows, cacheRates, summaryHint }: {
  tokenSeries: ChartSeries[];
  totalTokens: number | null;
  windows: WindowBucket[];
  cacheRates?: { points: (number | null)[]; average: number | null };
  summaryHint?: string | undefined;
}) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage ?? i18n.language;
  return <DesktopChart icon={<Database aria-hidden />} title={t("overview.tokenUsage")} tone="tokens" unit="tokens"
    summary={totalTokens == null ? "—" : formatCompactNumber(totalTokens, locale)} summaryHint={summaryHint}
    note={cacheRates && t("overview.tokenTrend.cacheRateSummary", {
      rate: cacheRates.average === null ? "—" : formatNumber(cacheRates.average / 100, locale, { style: "percent", maximumFractionDigits: 1 }),
    })}
    series={cacheRates ? [...tokenSeries, { tone: "cache-rate", label: t("overview.tokenTrend.cacheRate"),
      percentage: true, values: cacheRates.points }] : tokenSeries}
    windows={windows} formatValue={value => formatFullNumber(value, locale)} formatAxis={value => formatCompactNumber(value, locale)} />;
}

export function DesktopChart({
  icon, title, tone, unit, summary, summaryHint, note, series, seriesValues, bars, windows,
  formatValue, formatAxis, controls, pointLabel, details, emptyLabel, connectGaps,
}: {
  icon: ReactNode;
  title: string;
  tone: string;
  unit: "tokens" | "requests" | "tok/s" | "USD";
  summary: string;
  summaryHint?: string | undefined;
  note?: ReactNode;
  windows: WindowBucket[];
  formatValue: (chartValue: number, index: number) => string;
  formatAxis: (axisValue: number) => string;
  controls?: ReactNode;
  pointLabel?: (index: number) => string | undefined;
  details?: (index: number) => ReactNode;
  emptyLabel?: string;
  connectGaps?: boolean;
} & ({ series: ChartSeries[]; seriesValues?: never; bars?: never } | { seriesValues: (number | null)[]; series?: never; bars?: boolean })) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage ?? i18n.language;
  const all: ChartSeries[] = series ?? [{ tone, label: title, values: seriesValues }];
  const last = windows.length - 1;
  const ticks = [0, .25, .5, .75, 1].map(ratio => Math.round(last * ratio));
  return <OverviewChart icon={icon} title={title} tone={tone} unit={unit} summary={summary} hint={summaryHint} note={note}
    action={controls} windows={windows} locale={locale} bars={!!bars} connectGaps={connectGaps}
    series={all.map(item => ({ ...item, format: item.percentage ? value => formatCompactPercent(value / 100, locale, 1) : formatValue }))}
    formatAxis={formatAxis} legendLabel={unit === "tokens" ? t("overview.tokenTrend.legend") : title}
    noMeasurements={emptyLabel ?? t("overview.noMeasurements")} chooseMetric={t("overview.chooseMetric")} instructions={t("overview.chartKeys")}
    timeAxis={<div className="overview-chart-x-axis" style={{ gridTemplateColumns: `repeat(${windows.length}, minmax(0, 1fr))` }} aria-hidden>
      {windows.map((window, index) => <span key={window.startMs} data-tick={ticks.indexOf(index)}>{window.label}</span>)}
    </div>}
    intervalHeading={index => series ? <strong>{windows[index]!.fullLabel}</strong> : <span>{pointLabel?.(index) ?? windows[index]!.fullLabel}</span>}
    details={details} tooltip={props => <OverviewTooltip {...props} />} />;
}
