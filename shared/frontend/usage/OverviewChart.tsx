import { createContext, useContext, useId, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { formatCompactPercent } from "../formatting/numberFormatting";
import { chartLinePath, chartScale } from "./chartScale";
import { useChartCursor } from "./useChartCursor";

export type OverviewSeries = {
  tone: string;
  label: string;
  values: readonly (number | null)[];
  percentage?: boolean;
  hint?: string | undefined;
  format: (value: number, index: number) => string;
};

export type ChartTooltipProps = {
  id: string;
  trigger: RefObject<HTMLDivElement | null>;
  interval: RefObject<HTMLLIElement | null>;
  setActive: (index: number | null) => void;
  children: ReactNode;
};

type ChartProps = {
  icon: ReactNode;
  title: string;
  tone: string;
  summary: string;
  hint?: string | undefined;
  note?: ReactNode;
  action?: ReactNode;
  series: readonly OverviewSeries[];
  unit: "tokens" | "requests" | "tok/s" | "USD";
  bars?: boolean;
  connectGaps?: boolean | undefined;
  windows: readonly { startMs: number; href?: string | undefined }[];
  locale: string;
  timeAxis: ReactNode;
  formatAxis: (value: number) => string;
  intervalHeading: (index: number) => ReactNode;
  details?: ((index: number) => ReactNode) | undefined;
  result?: ((index: number) => string) | undefined;
  tooltip: (props: ChartTooltipProps) => ReactNode;
  openInterval?: ((href: string) => void) | undefined;
  legendLabel?: string | undefined;
  plotLabel?: string;
  description?: string;
  instructions: string;
  noMeasurements: string;
  chooseMetric: string;
};

// Retain only presentation across report changes, never values or links from a previous interval.
export type ChartLayout = Map<string, { hidden: string[]; height: number }>;
const Layout = createContext<ChartLayout | null>(null);

export function OverviewChartGroup({ children, layout }: { children: ReactNode; layout?: ChartLayout }) {
  const [memory] = useState<ChartLayout>(() => layout ?? new Map());
  return <Layout.Provider value={memory}>{children}</Layout.Provider>;
}

export function OverviewPlaceholder({ tone }: { tone: string }) {
  const height = useContext(Layout)?.get(tone)?.height;
  return <div className={`overview-loading ${tone}`} aria-hidden="true" style={{ height }}>
    <div className="overview-chart-header"><i /><i /></div>
    {["tokens", "performance", "profit"].includes(tone) && <div className="overview-chart-legend"><i /></div>}
    <div className="overview-loading-plot" />
  </div>;
}

export function OverviewChart({
  icon, title, tone, summary, hint, note, action, series, unit, bars, connectGaps, windows, locale,
  timeAxis, formatAxis, intervalHeading, details, result, tooltip, openInterval, legendLabel,
  plotLabel, description, instructions, noMeasurements, chooseMetric,
}: ChartProps) {
  const id = useId();
  const card = useRef<HTMLElement>(null);
  const trigger = useRef<HTMLDivElement>(null);
  const interval = useRef<HTMLLIElement>(null);
  const layout = useContext(Layout);
  const [hidden, setHidden] = useState(() => layout?.get(tone)?.hidden ?? []);
  useLayoutEffect(() => {
    const node = card.current;
    if (!layout || !node) return;
    const remember = (height: number) => {
      if (height > 0) layout.set(tone, { hidden, height });
    };
    remember(node.getBoundingClientRect().height);
    const observer = new ResizeObserver(([entry]) => remember(entry!.borderBoxSize[0]!.blockSize));
    observer.observe(node, { box: "border-box" });
    return () => observer.disconnect();
  }, [layout, tone, hidden]);
  const legend = series.length > 1;
  const visible = legend ? series.filter(item => !hidden.includes(item.tone)) : series;
  const { ceiling, percentMax, ticks, primary, rate } = chartScale(visible, unit);
  const lines = visible.map(item => {
    const max = item.percentage ? percentMax : ceiling;
    const min = ticks.at(-1)! * max;
    return { ...item, max, min, path: !bars && chartLinePath(item.values, max, min, connectGaps) };
  });
  const linked = !!openInterval && visible.length > 0 && windows.some(item => item.href);
  const last = windows.reduce((previous, item, index) =>
    (linked ? item.href : visible.some(line => line.values[index] != null)) ? index : previous, -1);
  const { active, setActive, events } = useChartCursor(windows.length, last, linked ? index => {
    const href = windows[index]?.href;
    if (href) openInterval(href);
  } : undefined);
  const interactive = last >= 0;
  const selected = interactive ? active : null;
  const showTooltip = selected !== null;
  const valueAt = (line: OverviewSeries, index: number) => {
    const value = line.values[index];
    return value == null ? "—" : line.format(value, index);
  };
  return <article ref={card} className={`overview-chart ${tone}`} aria-label={title}>
    <header className="overview-chart-header">
      <div className="overview-chart-heading">
        <h2 className="overview-chart-title">{icon}{title}</h2>
        {action}
      </div>
      <div className="overview-chart-total">
        <strong className="overview-chart-summary" data-relay-tooltip={hint} tabIndex={hint ? 0 : undefined}
          aria-label={hint ? `${summary}: ${hint}` : undefined}>{summary}</strong>
        {note && <small>{note}</small>}
      </div>
    </header>
    {windows.length > 0 && <>
      {legend && <div className="overview-chart-legend" role="group" aria-label={legendLabel ?? title}>
        {series.map(item => <button key={item.tone} type="button" className={`is-${item.tone}`}
          aria-pressed={!hidden.includes(item.tone)} data-relay-tooltip={item.hint} data-percentage={item.percentage || undefined}
          onClick={() => {
            setHidden(previous => previous.includes(item.tone) ? previous.filter(t => t !== item.tone) : [...previous, item.tone]);
            setActive(null);
          }}><i aria-hidden />{item.label}</button>)}
      </div>}
      <div className="overview-chart-body">
        {primary && <div className="overview-chart-y-axis" aria-hidden>{ticks.map(tick =>
          <span key={tick}>{tick ? formatAxis(tick * ceiling) : "0"}</span>)}</div>}
        <div className="overview-chart-plot">
          <div className="overview-chart-canvas" ref={trigger} data-link={selected !== null && windows[selected]?.href ? true : undefined}
            role={linked ? "link" : "group"} aria-label={plotLabel ?? title} tabIndex={interactive ? 0 : undefined}
            aria-disabled={linked ? !windows[selected ?? last]?.href : undefined}
            aria-describedby={interactive ? `${id}-keys${showTooltip ? ` ${id}-hint` : ""}` : undefined}
            {...(interactive && events)}>
            <svg viewBox="0 0 100 100" preserveAspectRatio="none" role={description ? "img" : undefined}
              aria-label={description} aria-hidden={!description || undefined}>
              <path className="overview-chart-grid" d={ticks.map((_, i) => `M0 ${100 * i / (ticks.length - 1)}H100`).join(" ")} />
              {lines.map(line => line.path && <path key={line.tone} className={`overview-chart-line is-${line.tone}`}
                data-percentage={line.percentage || undefined} d={line.path} />)}
            </svg>
            <ol className="overview-chart-points" aria-hidden style={{ gridTemplateColumns: `repeat(${windows.length}, minmax(0, 1fr))` }}>
              {windows.map((window, index) => <li key={window.startMs} ref={selected === index ? interval : undefined}
                data-active={selected === index || undefined}>
                {lines.map(({ tone, values, min, max, percentage }) => {
                  const value = values[index];
                  if (value == null) return null;
                  const isolated = values[index - 1] == null && values[index + 1] == null;
                  const y = (max - value) / (max - min) * 100;
                  return <span key={tone} className={`overview-chart-${bars ? "bar" : "dot"} is-${tone}`}
                    data-percentage={percentage || undefined}
                    data-isolated={isolated || undefined} data-value={value} data-negative={value < 0 || undefined}
                    style={bars ? { top: `${Math.min(y, max / (max - min) * 100)}%`, height: `${Math.abs(value) / (max - min) * 100}%` }
                      : { top: `${y}%` }} />;
                })}
              </li>)}
            </ol>
            {!primary && !rate && <span className="overview-chart-empty">{visible.length ? noMeasurements : chooseMetric}</span>}
            {showTooltip && tooltip({ id: `${id}-hint`, trigger, interval, setActive,
              children: !legend ? <>
                {intervalHeading(selected)}
                <strong>{valueAt(visible[0]!, selected)}</strong>
                {visible[0]!.values[selected] != null && details?.(selected)}
              </> : <>
                {intervalHeading(selected)}
                <dl className="overview-interval-rows">
                  {visible.map(line => <div key={line.tone} className={`is-${line.tone}`} data-percentage={line.percentage || undefined}>
                    <dt><i aria-hidden />{line.label}</dt><dd>{valueAt(line, selected)}</dd>
                  </div>)}
                  {result && <div className="overview-chart-result"><dt>{title}</dt><dd>{result(selected)}</dd></div>}
                </dl>
              </> })}
          </div>
          {timeAxis}
        </div>
        {rate && <div className="overview-chart-rate-axis" aria-hidden>{ticks.map(tick =>
          <span key={tick}>{formatCompactPercent(tick * percentMax / 100, locale, 0)}</span>)}</div>}
      </div>
      {interactive && <span id={`${id}-keys`} className="sr-only">{instructions}</span>}
    </>}
  </article>;
}
