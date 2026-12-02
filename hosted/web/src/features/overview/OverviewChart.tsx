import { useId, useRef, useState } from "react";
import type { CSSProperties, KeyboardEvent, PointerEvent, ReactNode } from "react";
import { HostedIntervalTooltip } from "../../components/HostedIntervalTooltip";
import type { IconComponent } from "../../components/Icons";
import { chartCeiling, chartLinePath } from "./chart-display";
import { useLocale } from "../../i18n/LocaleProvider";
import { useFormatters } from "../../i18n/format";

export interface ChartInterval { startMs: number; endMs: number; interval: string; href?: string | undefined }
export interface ChartSeries<B> {
  label: string; measure: (bucket: B) => number | null; tone: string; percentage?: boolean;
  exact?: ((bucket: B) => string) | undefined; hint?: string;
}

const timeOptions = { timeZone: "UTC", hour: "2-digit", minute: "2-digit", hourCycle: "h23" } as const;

// Hosted presentation only. Values and UTC buckets come from the existing model.
export function Chart<B extends ChartInterval>({ buckets, measure, icon: Icon, label, total, hint, note, unit, tone, mode = "bar", series, legendLabel, exact }: {
  buckets: readonly B[]; measure: (bucket: B) => number | null; icon: IconComponent;
  label: string; total: string; hint?: string | undefined; note?: ReactNode; unit: "tokens" | "requests" | "tok/s" | "USD"; tone: string;
  mode?: "bar" | "line"; series?: ChartSeries<B>[] | undefined; legendLabel?: string; exact?: (bucket: B) => string;
}) {
  const { t, locale } = useLocale();
  const { formatCompact, formatPercent } = useFormatters();
  const unitKeys = { tokens: "chart.tokens", requests: "chart.requests", "tok/s": "chart.tokensPerSecond" } as const;
  const unitLabel = unit === "USD" ? unit : t(unitKeys[unit]);
  const id = useId();
  const plot = useRef<HTMLDivElement>(null);
  const slot = useRef<HTMLLIElement>(null);
  const [active, setActive] = useState<number | null>(null);
  const [hidden, setHidden] = useState<string[]>([]);
  const allSeries: ChartSeries<B>[] = series ?? [{ label, measure, tone, exact }];
  const points = allSeries.filter(item => !hidden.includes(item.tone)).map(item => ({ ...item, values: buckets.map(item.measure) }));
  const ceiling = chartCeiling(points.filter(item => !item.percentage).flatMap(item => item.values), unit);
  const short = (value: number) => unit === "USD" ? value.toLocaleString(locale, { maximumFractionDigits: 6 }) : formatCompact(value);
  const axis = [short(ceiling), short(ceiling / 2), "0"];
  const from = buckets[0]?.startMs, to = buckets.at(-1)?.endMs;
  const showTime = from !== undefined && to !== undefined && to - from <= 86_400_000;
  const clock = from !== undefined && to !== undefined && to > from
    ? new Intl.DateTimeFormat(locale, showTime ? timeOptions : { timeZone: "UTC", day: "numeric", month: "numeric" }) : null;
  const timeTicks = clock && from !== undefined && to !== undefined
    ? Array.from({ length: 5 }, (_, index) => from + (to - from) * index / 4) : [];
  const tokenTrend = tone === "tokens" && !!series;
  const stem = tokenTrend ? "overview-token-trend" : "overview-chart";
  const measured = points.some(item => item.values.some(value => value !== null));
  const bucket = active === null ? undefined : buckets[active];
  const timeRange = bucket && (showTime && clock
    ? `${clock.format(bucket.startMs)}–${clock.format(bucket.endMs)}`
    : new Intl.DateTimeFormat(locale, { ...timeOptions, day: "numeric", month: "short" }).formatRange(bucket.startMs, bucket.endMs));
  const rate = points.some(item => item.percentage);
  const primary = points.some(item => !item.percentage);
  const bar = mode === "bar" && !series;
  const linked = buckets.some(item => item.href);
  const lastMeasured = buckets.reduce((last, item, index) => (linked ? !!item.href : points.some(point => point.values[index] !== null)) ? index : last, 0);
  function indexAt(clientX: number, node: HTMLDivElement) {
    const rect = node.getBoundingClientRect();
    return Math.max(0, Math.min(buckets.length - 1, Math.floor((clientX - rect.left) / rect.width * buckets.length)));
  }
  function pointAt(event: PointerEvent<HTMLDivElement>) {
    setActive(indexAt(event.clientX, event.currentTarget));
  }
  function navigate(event: KeyboardEvent<HTMLDivElement>) {
    const current = active ?? lastMeasured;
    if (event.key === "Escape") { setActive(null); event.stopPropagation(); return; }
    if (event.key === "Enter" && linked) {
      event.preventDefault();
      const href = buckets[current]?.href;
      if (href) location.assign(href);
      return;
    }
    if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
    event.preventDefault();
    setActive(event.key === "Home" ? 0 : event.key === "End" ? buckets.length - 1
      : Math.max(0, Math.min(buckets.length - 1, current + (event.key === "ArrowRight" ? 1 : -1))));
  }
  return <article className={`overview-chart hosted-chart ${tone}${tokenTrend ? " overview-token-trend" : ""}`} aria-label={label}>
    <header className="hosted-chart-header">
      <h2 className="hosted-chart-title"><Icon aria-hidden="true" />{label}</h2>
      <div className={`hosted-chart-total${tokenTrend ? " overview-token-trend-summary" : ""}`}>
        <strong className="overview-chart-summary" data-relay-tooltip={hint} tabIndex={hint ? 0 : undefined}>{total}</strong>
        {note && <small>{note}</small>}
      </div>
    </header>
    {series && <div className="hosted-chart-legend" role="group" aria-label={legendLabel ?? t("chart.tokenMetrics")}>
      {series.map(item => <button key={item.tone} type="button" className={`is-${item.tone}`} aria-pressed={!hidden.includes(item.tone)}
        data-relay-tooltip={item.hint}
        onClick={() => { setHidden(previous => previous.includes(item.tone) ? previous.filter(value => value !== item.tone) : [...previous, item.tone]); setActive(null); }}>
        <i aria-hidden="true" />{item.label}
      </button>)}
    </div>}
    <div className="hosted-chart-body" data-rate-axis={rate} data-primary-axis={primary}>
      {primary && <div className="hosted-chart-axis" aria-hidden="true">{axis.map((value, index) => <span key={index}>{value}</span>)}</div>}
      <div className={`${stem}-plot hosted-chart-plot`}>
        <div ref={plot} className="hosted-chart-canvas" role={linked ? "link" : "group"} aria-label={t("chart.timeChart", { label })} tabIndex={0}
          data-link={bucket?.href ? true : undefined} aria-disabled={linked ? !(bucket ?? buckets[lastMeasured])?.href : undefined}
          aria-describedby={`${id}-instructions${bucket && points.length ? ` ${id}-tooltip` : ""}`}
          onPointerMove={pointAt} onPointerDown={pointAt}
          onClick={linked ? event => { const href = buckets[indexAt(event.clientX, event.currentTarget)]?.href; if (href) location.assign(href); } : undefined}
          onPointerLeave={event => { if (event.pointerType !== "touch" && !event.currentTarget.matches(":focus-visible")) setActive(null); }}
          onFocus={() => setActive(current => current ?? lastMeasured)} onBlur={() => setActive(null)} onKeyDown={navigate}>
          <svg role="img" aria-label={t("chart.accessibleDescription", { label, unit: unitLabel })} viewBox="0 0 100 100" preserveAspectRatio="none">
            <path className="hosted-chart-grid" d="M0 0H100 M0 50H100 M0 100H100" />
            {!bar && points.map(item => <path key={item.tone} className={`hosted-chart-line is-${item.tone}`} d={chartLinePath(item.values, item.percentage ? 100 : ceiling)} />)}
          </svg>
          <ol className="hosted-chart-points" aria-hidden="true" style={{ gridTemplateColumns: `repeat(${buckets.length}, minmax(0, 1fr))` }}>
            {buckets.map((item, index) => <li key={item.startMs} ref={active === index ? slot : undefined} data-active={active === index}>
              {points.map(point => {
                const value = point.values[index];
                if (value === null || value === undefined) return null;
                const ratio = value / (point.percentage ? 100 : ceiling);
                const isolated = point.values[index - 1] == null && point.values[index + 1] == null;
                return <span key={point.tone} className={`hosted-chart-mark ${bar ? "hosted-chart-bar" : "hosted-chart-dot"} is-${point.tone}`}
                  data-isolated={isolated} data-last={index === lastMeasured} data-interval={item.interval} data-value={value}
                  style={(bar ? { height: `${ratio * 100}%` } : { top: `${(1 - ratio) * 100}%` }) as CSSProperties} />;
              })}
            </li>)}
          </ol>
          {!measured && <span className="hosted-chart-empty">{t(points.length ? "chart.noMeasurements" : "chart.chooseAMetric")}</span>}
        </div>
        {clock && <div className="hosted-chart-time-axis" aria-hidden="true">
          {timeTicks.map((ms, index) => <time dateTime={new Date(ms).toISOString()} key={index}>
            {clock.format(ms)}{index === timeTicks.length - 1 ? " UTC" : ""}
          </time>)}
        </div>}
      </div>
      {rate && <div className="hosted-chart-axis hosted-chart-rate-axis" aria-hidden="true">{[1, .5, 0].map(value => <span key={value}>{formatPercent(value, 0)}</span>)}</div>}
      {bucket && points.length > 0 && <HostedIntervalTooltip id={`${id}-tooltip`} className="hosted-chart-tooltip"
        trigger={plot} interval={slot} setActive={setActive}>
        <strong className="hosted-tooltip-heading" aria-hidden="true">{timeRange}</strong>
        <span className="sr-only">{bucket.interval}</span>
        <dl className="hosted-tooltip-rows">{points.map(item => <div key={item.tone} className={`is-${item.tone}`}>
          <dt><i aria-hidden="true" />{item.label}</dt>
          <dd>{item.exact ? item.exact(bucket) : item.values[active!] === null ? "—" : item.percentage ? formatPercent(item.values[active!]! / 100) : `${item.values[active!]!.toLocaleString(locale, { maximumFractionDigits: unit === "tok/s" ? 2 : 6 })}${unit === "tokens" || unit === "requests" ? "" : ` ${unitLabel}`}`}</dd>
        </div>)}</dl>
      </HostedIntervalTooltip>}
    </div>
    <span id={`${id}-instructions`} className="sr-only">{t("chart.keyboardHelp")}{linked && ` ${t("report.chartKeyboard")}`}</span>
  </article>;
}
