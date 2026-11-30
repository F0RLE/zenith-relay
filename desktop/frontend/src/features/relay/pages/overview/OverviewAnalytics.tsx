import type { ReactNode } from "react";
import { memo, useMemo } from "react";
import { Activity, CreditCard, Database, Gauge, Timer } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { UsageTotals } from "../../api/types";
import { formatApproximateUsd, formatScaledUsd, pricedUsd } from "../../../../../../../shared/frontend/currencyFormatting";
import { OptionMenu, Tabs } from "../../components/Ui";
import { formatNumber } from "../../../../../../../shared/frontend/numberFormatting";
import { formatTokenSpeed, observedTokensPerSecond } from "../../usageSpeed";
import { cacheHitRate, formatCompactNumber, formatFullNumber } from "../../usageTotals";
import { fillBuckets, lineSegments, type Analytics, type Range, type WindowBucket } from "./overviewAnalyticsModel";

type RangeItems = { id: Range; label: string }[];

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
  const requestSeries = useMemo(() => buckets.map((totals) => totals.requests || null), [buckets]);
  const apiCostSeries = useMemo(() => buckets.map((totals) => pricedUsd(totals.apiEquivalent)), [buckets]);
  const generationSpeedSeries = useMemo(() => buckets.map((totals) => observedTokensPerSecond(totals.generationOutputTokens, totals.generationMs)), [buckets]);
  const endToEndSpeedSeries = useMemo(() => buckets.map((totals) => observedTokensPerSecond(totals.speedOutputTokens, totals.speedDurationMs)), [buckets]);
  const totals = analytics?.totals;
  const rangeTabs = useMemo<RangeItems>(() => [{ id: "today", label: t("overview.ranges.today") }, { id: "week", label: t("overview.ranges.week") }, { id: "month", label: t("overview.ranges.month") }], [t]);

  return <OverviewAnalyticsPanel range={range} setRange={setRange} rangeItems={rangeTabs}
    loading={loading} hasData={totals !== undefined}
    controls={<OptionMenu className="overview-scope-menu" label={t("overview.scopeLabel")} value={scope} onChange={setScope} options={scopeOptions} />}
    message={error ? <p className="overview-analytics-message error-text" role="alert">{t("overview.analyticsUnavailable")}</p> : null}>
    {totals ? <>
      <LocalTokenUsageTrend buckets={buckets} totals={totals} windows={windows} />
      <OverviewChart
        icon={<CreditCard aria-hidden />}
        title={t("usage.apiEquivalent")}
        summary={formatApproximateUsd(pricedUsd(totals.apiEquivalent), locale)}
        seriesValues={apiCostSeries}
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
        seriesValues={requestSeries}
        windows={windows}
        variant="bars"
        tone="requests"
        formatValue={(chartValue) => formatFullNumber(chartValue, locale)}
        formatAxis={(axisValue) => formatFullNumber(axisValue, locale)}
      />
      <OverviewChart
        icon={<Gauge aria-hidden />}
        title={t("usage.generationSpeed")}
        summary={formatTokenSpeed(observedTokensPerSecond(totals.generationOutputTokens, totals.generationMs), locale, t("usage.tokensPerSecondUnit"))}
        seriesValues={generationSpeedSeries}
        windows={windows}
        variant="line"
        tone="speed"
        formatValue={(chartValue) => formatTokenSpeed(chartValue, locale, t("usage.tokensPerSecondUnit"))}
        formatAxis={(axisValue) => formatNumber(axisValue, locale, { maximumFractionDigits: 1 })}
      />
      <OverviewChart
        icon={<Timer aria-hidden />}
        title={t("usage.summaryMetrics.e2eSpeed")}
        summary={formatTokenSpeed(observedTokensPerSecond(totals.speedOutputTokens, totals.speedDurationMs), locale, t("usage.tokensPerSecondUnit"))}
        seriesValues={endToEndSpeedSeries}
        windows={windows}
        variant="line"
        tone="e2e-speed"
        formatValue={(chartValue) => formatTokenSpeed(chartValue, locale, t("usage.tokensPerSecondUnit"))}
        formatAxis={(axisValue) => formatNumber(axisValue, locale, { maximumFractionDigits: 1 })}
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

function LocalTokenUsageTrend({ buckets, totals, windows }: { buckets: UsageTotals[]; totals: UsageTotals; windows: WindowBucket[] }) {
  const { t } = useTranslation();
  const tokenSeries = [
    { label: t("overview.tokenTrend.input"), color: "input", points: buckets.map((totals) => totals.requests > 0 || totals.inputTokens > 0 ? totals.inputTokens : null) },
    { label: t("overview.tokenTrend.output"), color: "output", points: buckets.map((totals) => totals.requests > 0 || totals.outputTokens > 0 ? totals.outputTokens : null) },
    { label: t("overview.tokenTrend.cacheWrite"), color: "cache-write", points: buckets.map((totals) => totals.cacheWriteInputSamples ? totals.cacheWriteInputTokens ?? 0 : null) },
    { label: t("overview.tokenTrend.cacheRead"), color: "cache-read", points: buckets.map((totals) => totals.cachedInputSamples ? totals.cachedInputTokens : null) },
  ];
  return <TokenUsageTrend tokenSeries={tokenSeries} totalTokens={totals.totalTokens} windows={windows}
    cacheRates={{ points: buckets.map(cacheHitRate), average: cacheHitRate(totals) }} />;
}

export function TokenUsageTrend({ tokenSeries, totalTokens, windows, cacheRates, summaryHint }: {
  tokenSeries: { color: string; label: string; points: (number | null)[] }[];
  totalTokens: number | null;
  windows: WindowBucket[];
  cacheRates?: { points: (number | null)[]; average: number | null };
  summaryHint?: string | undefined;
}) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage ?? i18n.language;
  const maxTokens = Math.max(0, ...tokenSeries.flatMap((series) => series.points.filter((tokenValue): tokenValue is number => tokenValue != null))) || 1;
  const hasData = tokenSeries.some((series) => series.points.some((tokenValue) => tokenValue != null && (!cacheRates || tokenValue > 0)));
  const summary = totalTokens == null ? "—" : formatCompactNumber(totalTokens, locale);
  return <article className="overview-chart tokens overview-token-trend">
    <header className="overview-token-trend-header">
      <div className="overview-chart-title"><Database aria-hidden /><span><strong>{t("overview.tokenUsage")}</strong></span></div>
      <div className="overview-token-trend-summary">
        <strong className="overview-chart-summary" data-relay-tooltip={summaryHint} tabIndex={summaryHint ? 0 : undefined}
          aria-label={summaryHint ? `${summary}: ${summaryHint}` : undefined}>{summary}</strong>
        {cacheRates && <small>{cacheRates.average == null ? "—" : `${cacheRates.average.toFixed(0)}% ${t("overview.tokenTrend.cacheRateShort")}`}</small>}
      </div>
    </header>
    {windows.length > 0 && <><div className="overview-token-trend-legend" aria-label={t("overview.tokenTrend.legend")}>
      {tokenSeries.map((series) => <span key={series.color} className={`is-${series.color}`}><i aria-hidden />{series.label}</span>)}
      {cacheRates && <span className="is-cache-rate"><i aria-hidden />{t("overview.tokenTrend.cacheRate")}</span>}
    </div>
    <div className="overview-token-trend-body">
      <div className="overview-token-trend-axis" aria-hidden>{(hasData || cacheRates) && <><span>{formatCompactNumber(maxTokens, locale)}</span><span>{formatCompactNumber(maxTokens / 2, locale)}</span><span>0</span></>}</div>
      <div className="overview-token-trend-plot">
        <div className="overview-token-trend-canvas">
          <svg aria-hidden viewBox="0 0 100 100" preserveAspectRatio="none">
            <path className="overview-chart-grid" d="M0 0H100 M0 50H100 M0 100H100" />
            {tokenSeries.map((series) => lineSegments(series.points, maxTokens).map((path, index) => (
              <path className={`overview-token-trend-line is-${series.color}`} d={path} key={`${series.color}-${index}`} />
            )))}
            {cacheRates && lineSegments(cacheRates.points, 100).map((path, index) => (
              <path className="overview-token-trend-line is-cache-rate" d={path} key={`cache-rate-${index}`} />
            ))}
          </svg>
          <ol className="overview-token-trend-points" style={{ gridTemplateColumns: `repeat(${windows.length}, minmax(0, 1fr))` }}>
            {windows.map((window, index) => {
              const cacheRate = cacheRates?.points[index];
              return (
                <li key={window.startMs}>
                  {tokenSeries.map((series) => {
                    const tokenValue = series.points[index];
                    if (tokenValue == null) return null;
                    const amount = formatCompactNumber(tokenValue, locale);
                    return (
                      <span
                        key={series.color}
                        tabIndex={0}
                        className={`overview-token-trend-dot is-${series.color}`}
                        style={{ top: `${(1 - tokenValue / maxTokens) * 100}%` }}
                        aria-label={`${window.fullLabel}: ${series.label} ${amount}`}
                      >
                        <span role="tooltip">{window.fullLabel}<strong>{series.label}: {amount}</strong></span>
                      </span>
                    );
                  })}
                  {cacheRate == null ? null : (
                    <span
                      tabIndex={0}
                      className="overview-token-trend-dot is-cache-rate"
                      style={{ top: `${100 - cacheRate}%` }}
                      aria-label={`${window.fullLabel}: ${t("overview.tokenTrend.cacheRate")} ${cacheRate.toFixed(0)}%`}
                    >
                      <span role="tooltip">{window.fullLabel}<strong>{t("overview.tokenTrend.cacheRate")}: {cacheRate.toFixed(0)}%</strong></span>
                    </span>
                  )}
                </li>
              );
            })}
          </ol>
          {!hasData ? <span className="overview-chart-empty">{t("overview.noMeasurements")}</span> : null}
        </div>
        <ChartTimeAxis windows={windows} />
      </div>
      <div className="overview-token-trend-rate-axis" aria-hidden>{cacheRates && <><span>100%</span><span>50%</span><span>0%</span></>}</div>
    </div></>}
  </article>;
}
export function OverviewChart({
  icon,
  title,
  summary,
  seriesValues,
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
  seriesValues: Array<number | null>;
  windows: WindowBucket[];
  variant: "bars" | "line";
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
}) {
  const { t } = useTranslation();
  const measured = seriesValues.filter((chartValue): chartValue is number => chartValue != null);
  const max = Math.max(0, ...measured) || 1;
  const hasData = measured.length > 0;
  const axisLabels = hasData || !hideEmptyScale ? [formatAxis(max), formatAxis(max / 2), "0"] : [];
  const segments = variant === "line" ? lineSegments(seriesValues, max, connectGaps) : [];
  return <article className={`overview-chart ${tone}`}>
    <header><div className="overview-chart-title">{icon}<span><strong>{title}</strong></span></div>{controls}<strong className="overview-chart-summary" data-relay-tooltip={summaryHint} tabIndex={summaryHint ? 0 : undefined} aria-label={summaryHint ? `${summary}: ${summaryHint}` : undefined}>{summary}</strong></header>
    {windows.length > 0 && <div className="overview-chart-body">
      <div className="overview-chart-y-axis" aria-hidden>{axisLabels.map((label, index) => <span key={index}>{label}</span>)}</div>
      <div className="overview-chart-plot">
        <div className="overview-chart-canvas">
          <svg aria-hidden viewBox="0 0 100 100" preserveAspectRatio="none">
            <path className="overview-chart-grid" d="M0 0H100 M0 50H100 M0 100H100" />
            {segments.map((path, index) => <path className="overview-chart-line" d={path} key={index} />)}
          </svg>
          <ol className={`overview-chart-points ${variant}`} style={{ gridTemplateColumns: `repeat(${seriesValues.length}, minmax(0, 1fr))` }}>
            {seriesValues.map((chartValue, index) => {
              const window = windows[index];
              if (!window) return null;
              const ratio = chartValue == null ? 0 : chartValue / max;
              const label = chartValue == null ? t("common.unknown") : formatValue(chartValue);
              const timeLabel = pointLabel?.(index) ?? window.fullLabel;
              return (
                <li key={window.startMs}>
                  {variant === "bars" && chartValue != null ? (
                    <span tabIndex={0} className="overview-chart-bar" style={{ height: `${Math.max(3, ratio * 100)}%` }} aria-label={`${timeLabel}: ${label}`}>
                      <span role="tooltip">{timeLabel}<strong>{label}</strong>{details?.(index)}</span>
                    </span>
                  ) : null}
                  {variant === "line" && chartValue != null ? (
                    <span tabIndex={0} className="overview-chart-dot" style={{ top: `${(1 - ratio) * 100}%` }} aria-label={`${timeLabel}: ${label}`}>
                      <span role="tooltip">{timeLabel}<strong>{label}</strong>{details?.(index)}</span>
                    </span>
                  ) : null}
                </li>
              );
            })}
          </ol>
          {!hasData ? <span className="overview-chart-empty">{emptyLabel ?? t("overview.noMeasurements")}</span> : null}
        </div>
        <ChartTimeAxis windows={windows} />
      </div>
      <div className="overview-chart-y-axis overview-chart-y-axis-right" aria-hidden>{axisLabels.map((label, index) => <span key={index}>{label}</span>)}</div>
    </div>}
  </article>;
}
