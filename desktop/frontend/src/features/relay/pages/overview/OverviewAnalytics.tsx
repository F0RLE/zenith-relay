import type { ReactNode } from "react";
import { memo, useMemo, useState } from "react";
import { Activity, CreditCard, Database, Gauge } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { UsageTotals } from "../../api/types";
import { formatApproximateUsd, formatScaledUsd, pricedUsd } from "../../../../../../../shared/frontend/currencyFormatting";
import { OptionMenu, Tabs } from "../../components/Ui";
import { formatNumber } from "../../../../../../../shared/frontend/numberFormatting";
import { formatTokenSpeed, observedTokensPerSecond } from "../../usageSpeed";
import { cacheHitRate, formatCompactNumber, formatFullNumber } from "../../usageTotals";
import { fillBuckets, lineSegments, type Analytics, type Range, type WindowBucket } from "./overviewAnalyticsModel";
import { OverviewPlot } from "./OverviewPlot";

type RangeItems = { id: Range; label: string }[];
type ChartSeries = { tone: string; label: string; values: (number | null)[]; hint?: string };

function seriesMax(series: readonly ChartSeries[]) {
  return Math.max(0, ...series.flatMap(item => item.values.filter(value => value != null))) || 1;
}

function lastMeasuredSlot(windows: WindowBucket[], series: readonly ChartSeries[]) {
  return windows.reduce((last, _, index) => series.some(item => item.values[index] != null) ? index : last, -1);
}

function useChartSeries(series: readonly ChartSeries[]) {
  const [hidden, setHidden] = useState<Record<string, boolean>>({});
  const toggle = (tone: string) => setHidden(previous => ({ ...previous, [tone]: !previous[tone] }));
  return { visible: series.filter(item => !hidden[item.tone]), legend: { series, hidden, toggle } };
}

function ChartLegend({ label, series, hidden, toggle, tokens }: {
  label: string;
  series: readonly ChartSeries[];
  hidden: Record<string, boolean>;
  toggle: (tone: string) => void;
  tokens?: boolean;
}) {
  return <div className={`overview-chart-legend${tokens ? " overview-token-trend-legend" : ""}`} role="group" aria-label={label}>
    {series.map(({ tone, label, hint }) => <button key={tone} type="button" className={`is-${tone}`} aria-pressed={!hidden[tone]}
      data-relay-tooltip={hint} onClick={() => toggle(tone)}>
      <i aria-hidden />{label}
    </button>)}
  </div>;
}

export function OverviewAnalyticsPanel({ range, setRange, rangeItems, controls, loading, hasData, message, children }: {
  range: Range;
  setRange: (range: Range) => void;
  rangeItems: RangeItems;
  controls?: ReactNode;
  loading: boolean;
  hasData: boolean;
  message?: ReactNode;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  return <section className={`overview-analytics ${loading ? "loading" : ""} ${hasData ? "has-data" : ""}`} aria-busy={loading}>
    <header className="overview-analytics-header">
      <h2>{t("overview.analytics")}</h2>
      <div className="overview-analytics-controls">
        {controls}
        <Tabs value={range} onChange={selected => setRange(selected as Range)} label={t("overview.period")} items={rangeItems} />
      </div>
    </header>
    {message}
    {children && <div className="overview-chart-stack">{children}</div>}
  </section>;
}

type AnalyticsPanelProps = {
  range: Range;
  setRange: (range: Range) => void;
  windows: WindowBucket[];
  analytics: Analytics | null;
  loading: boolean;
  error: boolean;
  scope: string;
  setScope: (scope: string) => void;
  scopeOptions: Array<{ value: string; label: string }>;
  capacity?: ReactNode;
};

function AnalyticsPanel({
  range,
  setRange,
  windows,
  analytics,
  loading,
  error,
  scope,
  setScope,
  scopeOptions,
  capacity,
}: AnalyticsPanelProps) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage ?? i18n.language;
  const buckets = useMemo(() => analytics ? fillBuckets(windows, analytics.buckets) : [], [analytics, windows]);
  const points = useMemo(() => ({
    requests: buckets.map(totals => totals.requests || null),
    cost: buckets.map(totals => pricedUsd(totals.apiEquivalent)),
    speed: buckets.map(totals => observedTokensPerSecond(totals.generationOutputTokens, totals.generationMs)),
    withWait: buckets.map(totals => observedTokensPerSecond(totals.speedOutputTokens, totals.speedDurationMs)),
  }), [buckets]);
  const formatSpeed = (value: number | null) => formatTokenSpeed(value, locale, t("usage.tokensPerSecondUnit"));
  const count = (value: number) => formatFullNumber(value, locale);
  const totals = analytics?.totals;
  const rangeTabs = useMemo<RangeItems>(() => [{ id: "today", label: t("overview.ranges.today") }, { id: "week", label: t("overview.ranges.week") }, { id: "month", label: t("overview.ranges.month") }], [t]);

  return <OverviewAnalyticsPanel range={range} setRange={setRange} rangeItems={rangeTabs}
    loading={loading} hasData={totals !== undefined}
    controls={<OptionMenu className="overview-scope-menu" label={t("overview.scopeLabel")} value={scope} onChange={setScope} options={scopeOptions} />}
    message={error ? <p className="overview-analytics-message error-text" role="alert">{t("overview.analyticsUnavailable")}</p> : null}>
    {totals ? <>
      <LocalTokenUsageTrend buckets={buckets} totals={totals} windows={windows} />
      <OverviewChart
        icon={<Gauge aria-hidden />}
        title={t("overview.performance")}
        summary={formatSpeed(observedTokensPerSecond(totals.generationOutputTokens, totals.generationMs))}
        summaryHint={t("usage.generationSpeedHint")}
        series={[
          { tone: "speed", label: t("usage.generationSpeed"), values: points.speed },
          { tone: "e2e-speed", label: t("overview.includingWaitTime"), values: points.withWait, hint: t("overview.totalSpeedHint") },
        ]}
        windows={windows}
        variant="line"
        tone="performance"
        formatValue={formatSpeed}
        formatAxis={(value) => formatNumber(value, locale, { maximumFractionDigits: 1 })}
        hideEmptyScale
      />
      <OverviewChart
        icon={<CreditCard aria-hidden />}
        title={t("usage.apiEquivalent")}
        summary={formatApproximateUsd(pricedUsd(totals.apiEquivalent), locale)}
        seriesValues={points.cost}
        windows={windows}
        variant="bars"
        tone="cost"
        formatValue={(chartValue) => formatApproximateUsd(chartValue, locale)}
        formatAxis={(axisValue) => formatScaledUsd(axisValue, locale)}
      />
      <OverviewChart
        icon={<Activity aria-hidden />}
        title={t("usage.requests")}
        summary={formatCompactNumber(totals.requests, locale)}
        seriesValues={points.requests}
        windows={windows}
        variant="bars"
        tone="requests"
        formatValue={count}
        formatAxis={count}
      />
      {capacity}
    </> : capacity}
  </OverviewAnalyticsPanel>;
}

export default memo(AnalyticsPanel);

function ChartTimeAxis({ windows }: { windows: WindowBucket[] }) {
  const last = windows.length - 1;
  const intervals = windows.length <= 7 ? 2 : 3;
  const compact = Array.from({ length: intervals + 1 }, (_, tick) => Math.round(tick * last / intervals));
  return <div className="overview-chart-x-axis" style={{ gridTemplateColumns: `repeat(${windows.length}, minmax(0, 1fr))` }} aria-hidden>
    {windows.map((window, index) => <span key={window.startMs}
      data-visible={window.showLabel} data-compact={compact.includes(index)}>{window.label}</span>)}
  </div>;
}

function chartScale(className: string, ticks?: string[]) {
  return <div className={className} aria-hidden>{ticks?.map((label, index) => <span key={index}>{label}</span>)}</div>;
}

function chartGrid(series: readonly ChartSeries[] | undefined, max: number, lineClass: string, connectGaps?: boolean) {
  return <svg aria-hidden viewBox="0 0 100 100" preserveAspectRatio="none">
    <path className="overview-chart-grid" d="M0 0H100 M0 50H100 M0 100H100" />
    {series?.flatMap(({ tone, values }) => lineSegments(values, tone === "cache-rate" ? 100 : max, connectGaps).map((path, index) =>
      <path className={`${lineClass} is-${tone}`} d={path} key={`${tone}-${index}`} />))}
  </svg>;
}

function chartMarks(series: readonly ChartSeries[], index: number, max: number, className: string, bars = false) {
  return series.map(({ tone, values }) => {
    const value = values[index];
    if (value == null) return null;
    const percent = value / (tone === "cache-rate" ? 100 : max) * 100;
    return <span key={tone} className={`${className} is-${tone}`}
      style={bars ? { height: `${Math.max(3, percent)}%` } : { top: `${100 - percent}%` }} />;
  });
}

function chartInterval(heading: string, series: readonly ChartSeries[], index: number, formatValue: (value: number, tone: string) => string) {
  return <>
    <strong>{heading}</strong>
    <dl className="overview-interval-rows">
      {series.map(({ tone, label, values }) => {
        const value = values[index];
        return <div key={tone} className={`is-${tone}`}>
          <dt><i aria-hidden />{label}</dt><dd>{value == null ? "—" : formatValue(value, tone)}</dd>
        </div>;
      })}
    </dl>
  </>;
}

function LocalTokenUsageTrend({ buckets, totals, windows }: { buckets: UsageTotals[]; totals: UsageTotals; windows: WindowBucket[] }) {
  const { t } = useTranslation();
  const tokenSeries = [
    { label: t("overview.tokenTrend.input"), tone: "input", values: buckets.map((totals) => totals.requests > 0 || totals.inputTokens > 0 ? totals.inputTokens : null) },
    { label: t("overview.tokenTrend.output"), tone: "output", values: buckets.map((totals) => totals.requests > 0 || totals.outputTokens > 0 ? totals.outputTokens : null) },
    { label: t("overview.tokenTrend.cacheWrite"), tone: "cache-write", values: buckets.map((totals) => totals.cacheWriteInputSamples ? totals.cacheWriteInputTokens ?? 0 : null) },
    { label: t("overview.tokenTrend.cacheRead"), tone: "cache-read", values: buckets.map((totals) => totals.cachedInputSamples ? totals.cachedInputTokens : null) },
  ];
  return <TokenUsageTrend tokenSeries={tokenSeries} totalTokens={totals.totalTokens} windows={windows}
    cacheRates={{ points: buckets.map(cacheHitRate), average: cacheHitRate(totals) }} />;
}

export function TokenUsageTrend({ tokenSeries, totalTokens, windows, cacheRates, summaryHint }: {
  tokenSeries: ChartSeries[];
  totalTokens: number | null;
  windows: WindowBucket[];
  cacheRates?: { points: (number | null)[]; average: number | null };
  summaryHint?: string | undefined;
}) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage ?? i18n.language;
  const { visible, legend } = useChartSeries(cacheRates
    ? [...tokenSeries, { tone: "cache-rate", label: t("overview.tokenTrend.cacheRate"), values: cacheRates.points }]
    : tokenSeries);
  const visibleTokens = visible.filter(item => item.tone !== "cache-rate");
  const showRateAxis = visibleTokens.length < visible.length;
  const maxTokens = seriesMax(visibleTokens);
  const lastMeasured = lastMeasuredSlot(windows, visible);
  const hasData = lastMeasured >= 0;
  const summary = totalTokens == null ? "—" : formatCompactNumber(totalTokens, locale);
  const tokenTicks = visibleTokens.length && (hasData || cacheRates)
    ? [formatCompactNumber(maxTokens, locale), formatCompactNumber(maxTokens / 2, locale), "0"] : undefined;
  return <article className="overview-chart tokens overview-token-trend">
    <header className="overview-token-trend-header">
      <div className="overview-chart-title"><Database aria-hidden /><span><strong>{t("overview.tokenUsage")}</strong></span></div>
      <div className="overview-token-trend-summary">
        <strong className="overview-chart-summary" data-relay-tooltip={summaryHint} tabIndex={summaryHint ? 0 : undefined}
          aria-label={summaryHint ? `${summary}: ${summaryHint}` : undefined}>{summary}</strong>
        {cacheRates && <small>{cacheRates.average == null ? "—" : `${cacheRates.average.toFixed(0)}% ${t("overview.tokenTrend.cacheRateShort")}`}</small>}
      </div>
    </header>
    {windows.length > 0 && <ChartLegend label={t("overview.tokenTrend.legend")} {...legend} tokens />}
    {windows.length > 0 && <div className="overview-token-trend-body">
      {chartScale("overview-token-trend-axis", tokenTicks)}
      <div className="overview-token-trend-plot">
        <OverviewPlot label={t("overview.tokenUsage")} windows={windows} lastMeasured={lastMeasured}
          className="overview-token-trend-canvas" pointsClassName="overview-token-trend-points"
          emptyLabel={hasData ? undefined : t(visible.length ? "overview.noMeasurements" : "overview.chooseMetric")}
          marks={index => chartMarks(visible, index, maxTokens, "overview-token-trend-dot")}
          hint={(index, window) => chartInterval(window.fullLabel, visible, index,
            (value, tone) => tone === "cache-rate" ? `${value.toFixed(0)}%` : formatFullNumber(value, locale))}>
          {chartGrid(visible, maxTokens, "overview-token-trend-line")}
        </OverviewPlot>
        <ChartTimeAxis windows={windows} />
      </div>
      {chartScale("overview-token-trend-rate-axis", showRateAxis ? ["100%", "50%", "0%"] : undefined)}
    </div>}
  </article>;
}

type ChartData =
  | { variant: "bars" | "line"; seriesValues: (number | null)[]; series?: never }
  | { variant: "line"; series: readonly ChartSeries[]; seriesValues?: never };

export function OverviewChart({
  icon,
  title,
  summary,
  seriesValues,
  series,
  windows,
  variant,
  tone,
  formatValue,
  formatAxis,
  controls,
  pointLabel,
  details,
  emptyLabel,
  summaryHint,
  connectGaps,
  hideEmptyScale,
}: {
  icon: ReactNode;
  title: string;
  summary: string;
  windows: WindowBucket[];
  tone: string;
  formatValue: (chartValue: number) => string;
  formatAxis: (axisValue: number) => string;
  controls?: ReactNode;
  pointLabel?: (index: number) => string | undefined;
  details?: (index: number) => ReactNode;
  emptyLabel?: string;
  summaryHint?: string | undefined;
  connectGaps?: boolean;
  hideEmptyScale?: boolean;
} & ChartData) {
  const { t } = useTranslation();
  const { visible, legend } = useChartSeries(series ?? [{ tone, label: title, values: seriesValues }]);
  const lastMeasured = lastMeasuredSlot(windows, visible);
  const hasData = lastMeasured >= 0;
  const max = seriesMax(visible);
  const ticks = hasData || !hideEmptyScale ? [formatAxis(max), formatAxis(max / 2), "0"] : undefined;
  const bars = variant === "bars";
  return <article className={`overview-chart ${tone}`}>
    <header><div className="overview-chart-title">{icon}<span><strong>{title}</strong></span></div>{controls}<strong className="overview-chart-summary" data-relay-tooltip={summaryHint} tabIndex={summaryHint ? 0 : undefined} aria-label={summaryHint ? `${summary}: ${summaryHint}` : undefined}>{summary}</strong></header>
    {series && <ChartLegend label={title} {...legend} />}
    {windows.length > 0 && <div className="overview-chart-body">
      {chartScale("overview-chart-y-axis", ticks)}
      <div className="overview-chart-plot">
        <OverviewPlot label={title} windows={windows} lastMeasured={lastMeasured}
          className="overview-chart-canvas" pointsClassName={`overview-chart-points ${variant}`}
          emptyLabel={hasData ? undefined : emptyLabel ?? t(visible.length ? "overview.noMeasurements" : "overview.chooseMetric")}
          marks={index => chartMarks(visible, index, max, bars ? "overview-chart-bar" : "overview-chart-dot", bars)}
          hint={(index, window) => {
            const label = pointLabel?.(index) ?? window.fullLabel;
            if (series) return chartInterval(label, visible, index, formatValue);
            const value = seriesValues?.[index];
            return <>
              <span>{label}</span>
              <strong>{value == null ? "—" : formatValue(value)}</strong>
              {value != null && details?.(index)}
            </>;
          }}>
          {chartGrid(bars ? undefined : visible, max, "overview-chart-line", connectGaps)}
        </OverviewPlot>
        <ChartTimeAxis windows={windows} />
      </div>
      {chartScale("overview-chart-y-axis overview-chart-y-axis-right", ticks)}
    </div>}
  </article>;
}
