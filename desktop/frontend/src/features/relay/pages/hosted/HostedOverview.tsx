import { Activity, ArrowRight, CircleAlert, Gauge, Users } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { HostedHours, HostedOverview } from "../../api/types/hostedDevice";
import { formatNumber } from "../../../../../../../shared/frontend/numberFormatting";
import { formatCompactNumber, formatFullNumber } from "../../usageTotals";
import { OverviewAnalyticsPanel, OverviewChart, TokenUsageTrend } from "../overview/OverviewAnalytics";
import { chartWindows, type Range } from "../overview/overviewAnalyticsModel";
import { OverviewMetrics } from "../overview/OverviewMetrics";
import { useHostedFormatting } from "./HostedObservations";

const hoursByRange: Record<Range, HostedHours> = { today: 24, week: 168, month: 720 };
const rangeByHours = { 24: "today", 168: "week", 720: "month" } as const;

export function HostedOverviewPanel({ value, hours, busy, error, onChange }: {
  value: HostedOverview | undefined;
  hours: HostedHours;
  busy: boolean;
  error: string | undefined;
  onChange: (hours: HostedHours) => void;
}) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage ?? i18n.language;
  const { date, count } = useHostedFormatting();
  const { pool, generation } = value?.metrics ?? {};
  const range = rangeByHours[hours];
  const buckets = value?.buckets ?? [];
  const windows = value?.buckets ? chartWindows(range, locale, new Date(value.as_of_ms), true) : [];
  const compact = (n: string | undefined) => n === undefined ? "—" : formatCompactNumber(Number(n), locale);
  const full = (n: number) => formatFullNumber(n, locale);
  const rate = (n: number) => formatNumber(n, locale, { maximumFractionDigits: 2 });
  const speed = (n: number) => `${rate(n)} ${t("usage.tokensPerSecondUnit")}`;
  const observed = value && new Date(value.as_of_ms);
  return <>
    <OverviewMetrics items={[
      { icon: <Activity aria-hidden />, label: t("overview.requestsToday"), value: compact(value?.requests) },
      { icon: <Users aria-hidden />, label: t("hosted.poolReady"),
        value: pool ? `${compact(pool.ready)} / ${compact(pool.members)}` : "—",
        hint: pool ? t("hosted.poolBusy", { busy: count(pool.busy) }) : undefined },
      { icon: <ArrowRight aria-hidden />, label: t("hosted.activeRequests"), value: compact(value?.active_requests),
        hint: value ? t("hosted.activeAttempts", { attempts: count(value.active_attempts) }) : undefined },
      { icon: <CircleAlert aria-hidden />, label: t("overview.errors"), value: compact(value?.errors) },
    ]} />
    <OverviewAnalyticsPanel range={range} setRange={next => { if (next !== range) onChange(hoursByRange[next]); }}
      rangeItems={[{ id: "today", label: t("usage.daily") }, { id: "week", label: t("usage.weekly") }, { id: "month", label: t("usage.monthly") }]}
      controls={observed && <time dateTime={observed.toISOString()}>{t("hosted.observedAt", { date: date(observed.getTime()) })}</time>}
      loading={busy} hasData={value !== undefined}
      message={error ? <p className="overview-analytics-message error-text" role="alert">{error}</p>
        : busy ? <p className="overview-analytics-state" role="status">{t("common.loading")}</p>
        : value && !value.buckets ? <p className="overview-analytics-state">{t("hosted.seriesUnavailable")}</p> : null}>
      {value && <>
        <TokenUsageTrend totalTokens={value.total_tokens === null ? null : Number(value.total_tokens)}
          summaryHint={value.requests !== "0" && (value.token_samples !== value.requests || value.partial_tokens !== "0")
            ? t("hosted.tokenCoverage", { samples: count(value.token_samples), requests: count(value.requests), partial: count(value.partial_tokens) })
            : undefined}
          windows={windows}
          tokenSeries={[
            { label: t("overview.tokenTrend.input"), color: "input", points: buckets.map(b => b.input_tokens === null ? null : Number(b.input_tokens)) },
            { label: t("overview.tokenTrend.output"), color: "output", points: buckets.map(b => b.output_tokens === null ? null : Number(b.output_tokens)) },
          ]} />
        <OverviewChart icon={<Activity aria-hidden />} title={t("usage.requests")} summary={compact(value.requests)}
          seriesValues={buckets.map(b => Number(b.requests) || null)} windows={windows}
          variant="bars" tone="requests" formatValue={full} formatAxis={rate} hideEmptyScale />
        <OverviewChart icon={<Gauge aria-hidden />} title={t("usage.generationSpeed")}
          summary={generation ? speed(generation.tokens_per_second) : "—"}
          summaryHint={generation ? t("hosted.speedCoverage", { samples: count(generation.samples) }) : undefined}
          seriesValues={buckets.map(b => b.generation?.tokens_per_second ?? null)} windows={windows}
          variant="line" tone="speed" formatValue={speed} formatAxis={rate} hideEmptyScale />
      </>}
    </OverviewAnalyticsPanel>
  </>;
}
