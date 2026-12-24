import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import { Activity, ArrowDown } from "@shared/ui/Icons";
import { formatNumber } from "@shared/formatting/numberFormatting";
import type { ProxySpeedTestResult as Sample } from "@/features/relay/api/types";
import { formatShortDateTime } from "@/features/relay/dateFormatting";

const d = "proxies.diagnostics.";

function rateNumber(rate: number | null | undefined, language: string) {
  if (rate == null || !Number.isFinite(rate)) return "—";
  if (rate > 0 && rate < 0.001) return `<${formatNumber(0.001, language, { maximumFractionDigits: 3 })}`;
  return formatNumber(rate, language, { maximumFractionDigits: rate < 1 ? 3 : 1 });
}

export function speedText(rate: number | null | undefined, t: TFunction, language: string) {
  return t("proxies.speedValue", { value: rateNumber(rate, language) });
}

export function speedError(code: Sample["errorCode"], t: TFunction) {
  return t(`proxies.speedErrors.${code}`, { defaultValue: t("proxies.speedFailed") });
}

export function latencyText({ idleMs, loadedMs }: Sample, loaded = loadedMs) {
  return loaded == null ? idleMs ?? "—" : `${idleMs ?? "—"} → ${loaded}`;
}

export function latencyChange({ idleMs, loadedMs }: Sample, t: TFunction) {
  if (loadedMs == null || idleMs == null) return null;
  const delta = loadedMs - idleMs;
  return <small data-warn={delta >= 100}>{t(`${d}delta`, { ms: `${delta > 0 ? "+" : ""}${delta}` })}</small>;
}

export function SpeedGraphs({ sample, comparison, running, limit, cancelled, previous }: {
  sample: Sample;
  comparison: { sample: Sample; label: string } | undefined;
  running: boolean;
  limit: number;
  cancelled: boolean;
  previous: Sample | undefined;
}) {
  const { t, i18n } = useTranslation();
  const language = i18n.language;
  const rate = running ? sample.rates.at(-1)?.[1] : sample.downloadMbps;
  const loaded = running ? sample.latencies.at(-1)?.[1] : sample.loadedMs;
  const other = comparison?.sample;
  const short = sample.errorCode === "proxy_speed_short";
  const prediction = previous?.downloadMbps ? limit * 8 / previous.downloadMbps : null;
  const warning = !running && !comparison && prediction != null && prediction < 5;
  const note = running ? null : cancelled ? t(`${d}cancelled`)
    : sample.errorCode ? speedError(sample.errorCode, t)
    : comparison ? t(`${d}comparison`, { name: comparison.label, time: formatShortDateTime(comparison.sample.measuredAtMs, language) })
    : warning ? t(`${d}prediction`, { time: formatNumber(prediction, language, { maximumFractionDigits: 1 }) })
    : t(`${d}method`);
  return <>
    <div className="proxy-graphs">
      <div className="proxy-metric">
        <span><ArrowDown aria-hidden />{t(running ? `${d}live` : short ? `${d}short` : `${d}download`)}</span>
        <strong>{rateNumber(rate, language)} <small>{t(`${d}mbps`)}</small></strong>
        <small>{sample.peakMbps ? t(`${d}peak`, { value: speedText(sample.peakMbps, t, language) }) : t(`${d}warmupDuration`)}</small>
        {comparison && <small className="proxy-secondary">{speedText(other?.downloadMbps, t, language)}</small>}
      </div>
      <Plot values={sample.rates} other={other?.rates ?? []} />
      <div className="proxy-metric">
        <span><Activity aria-hidden />{t(`${d}response`)}</span>
        <strong>{latencyText(sample, loaded)} <small>{t(`${d}ms`)}</small></strong>
        {latencyChange(sample, t) ?? (loaded != null && <small>{t(`${d}idleLoaded`)}</small>)}
        {other && <small className="proxy-secondary">{latencyText(other)} {t(`${d}ms`)}</small>}
      </div>
      <Plot values={sample.latencies} other={other?.latencies ?? []} latency />
    </div>
    {note && <small className={`proxy-measure-note${comparison ? " proxy-secondary" : ""}`}
      role="status" data-warn={Boolean(sample.errorCode || warning)}>{note}</small>}
  </>;
}

type Point = [number, number];

function Plot({ values, other, latency }: { values: Point[]; other: Point[]; latency?: boolean }) {
  const { t, i18n } = useTranslation();
  const all = values.concat(other);
  if (!all.length) return null;
  const max = Math.max(0.001, ...all.map(p => p[1]));
  const unit = 10 ** Math.floor(Math.log10(max));
  const ceiling = Math.ceil(max / unit) * unit;
  const point = ([at, v]: Point) => `${at / 20},${100 - (v / ceiling) * 100}`;
  const line = values.map(point).join(" ");
  const last = values.at(-1);
  return <div className="proxy-plot" data-latency={latency} aria-hidden>
    <div className="proxy-axis-y">{[ceiling, ceiling / 2, 0].map(n => <span key={n}>{rateNumber(n, i18n.language)}</span>)}</div>
    <div className="proxy-plot-inner">
      {!latency && <span className="proxy-warmup">{t(`${d}warmup`)}</span>}
      <svg viewBox="0 0 400 100" preserveAspectRatio="none">
        <rect width="100" height="100" fill="var(--relay-subtle)" />
        <path className="proxy-grid-lines" d="M0 0H400 M0 50H400 M0 100H400 M100 0V100" />
        {last && <polygon points={`${values[0]![0] / 20},100 ${line} ${last[0] / 20},100`} fill="currentColor" opacity=".09" />}
        {other.length > 0 && <polyline className="proxy-secondary" points={other.map(point).join(" ")} strokeDasharray="4 4" />}
        {last && <polyline points={line} />}
        {last && <path d={`M${point(last)}h0`} strokeWidth="6" />}
      </svg>
      {latency && <div className="proxy-axis-x">{[0, 2, 4, 6, 8].map(n => <span key={n}>{n === 8 ? t(`${d}seconds`, { value: 8 }) : n}</span>)}</div>}
    </div>
  </div>;
}
