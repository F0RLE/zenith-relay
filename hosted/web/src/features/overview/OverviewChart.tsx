import type { ReactNode } from "react";
import { OverviewChart } from "@shared/usage/OverviewChart";
import { HostedIntervalTooltip } from "@/components/HostedIntervalTooltip";
import type { IconComponent } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { useFormatters } from "@/i18n/format";

export interface ChartInterval { startMs: number; endMs: number; interval: string; href?: string | undefined }
export interface ChartSeries<B> {
  label: string; measure: (bucket: B) => number | null; tone: string; percentage?: boolean;
  exact?: ((bucket: B) => string) | undefined; hint?: string;
}

const timeOptions = { timeZone: "UTC", hour: "2-digit", minute: "2-digit", hourCycle: "h23" } as const;
const unitKeys = { tokens: "chart.tokens", requests: "chart.requests", "tok/s": "chart.tokensPerSecond", USD: "chart.usd" } as const;

// Use the report's exact UTC interval and original bigint amounts for readouts.
export function Chart<B extends ChartInterval>({ buckets, measure, icon: Icon, label, total, hint, note, action, unit, tone, mode = "bar", series, legendLabel, exact, tooltipResult, openInterval }: {
  buckets: readonly B[]; measure: (bucket: B) => number | null; icon: IconComponent;
  label: string; total: string; hint?: string | undefined; note?: ReactNode; unit: keyof typeof unitKeys; tone: string;
  mode?: "bar" | "line"; series?: ChartSeries<B>[] | undefined; legendLabel?: string; exact?: (bucket: B) => string;
  openInterval?: ((href: string) => void) | undefined; action?: ReactNode; tooltipResult?: (bucket: B) => string;
}) {
  const { t, locale } = useLocale();
  const { formatCompact, formatPercent, formatSpeed } = useFormatters();
  const all: ChartSeries<B>[] = series ?? [{ label, measure, tone, exact }];
  const linked = !!openInterval && buckets.some(item => item.href);
  const from = buckets[0]?.startMs, to = buckets.at(-1)?.endMs;
  const showTime = from !== undefined && to !== undefined && to - from <= 86_400_000;
  const clock = new Intl.DateTimeFormat(locale, showTime ? timeOptions : { timeZone: "UTC", day: "numeric", month: "numeric" });
  const ticks = from !== undefined && to !== undefined && to > from
    ? Array.from({ length: 5 }, (_, index) => from + (to - from) * index / 4) : [];
  const formatAxis = (value: number) => {
    if (unit !== "USD") return formatCompact(value);
    const amount = Math.abs(value);
    const number = amount >= 10000 ? formatCompact(amount) : amount.toLocaleString(locale, { maximumFractionDigits: 6 });
    return `${value < 0 ? "−" : ""}$${number}`;
  };
  return <OverviewChart icon={<Icon aria-hidden />} title={label} summary={total} hint={hint} note={note} action={action}
    tone={tone} unit={unit} locale={locale} windows={buckets} openInterval={openInterval} bars={!series && mode === "bar"}
    plotLabel={t("chart.timeChart", { label })} description={t("chart.accessibleDescription", { label, unit: t(unitKeys[unit]) })}
    legendLabel={legendLabel ?? t("chart.tokenMetrics")} noMeasurements={t("chart.noMeasurements")} chooseMetric={t("chart.chooseAMetric")}
    instructions={t("chart.keyboardHelp") + (linked ? ` ${t("report.chartKeyboard")}` : "")}
    series={all.map(item => ({
      ...item, values: buckets.map(item.measure),
      format: (value, index) => {
        if (item.exact) return item.exact(buckets[index]!);
        if (item.percentage) return formatPercent(value / 100);
        return unit === "tok/s" ? formatSpeed(value) : value.toLocaleString(locale, { maximumFractionDigits: 6 });
      },
    }))}
    formatAxis={formatAxis}
    timeAxis={<div className="overview-chart-time-axis" aria-hidden>
      {ticks.map((ms, index) => <time dateTime={new Date(ms).toISOString()} key={index}>
        {index === ticks.length - 1 ? t("format.utc", { time: clock.format(ms) }) : clock.format(ms)}
      </time>)}
    </div>}
    intervalHeading={index => {
      const bucket = buckets[index]!;
      const range = showTime ? `${clock.format(bucket.startMs)}–${clock.format(bucket.endMs)}`
        : new Intl.DateTimeFormat(locale, { ...timeOptions, day: "numeric", month: "short" }).formatRange(bucket.startMs, bucket.endMs);
      return <><strong className="hosted-tooltip-heading" aria-hidden>{range}</strong><span className="sr-only">{bucket.interval}</span></>;
    }}
    result={tooltipResult && (index => tooltipResult(buckets[index]!))}
    tooltip={({ id, trigger, interval, setActive, children }) => <HostedIntervalTooltip className="hosted-chart-tooltip"
      id={id} trigger={trigger} interval={interval} setActive={setActive}>{children}</HostedIntervalTooltip>} />;
}
