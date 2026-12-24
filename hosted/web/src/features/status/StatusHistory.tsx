import { useEffect, useId, useRef, useState } from "react";
import { HostedIntervalTooltip } from "@/components/HostedIntervalTooltip";
import { useLocale } from "@/i18n/LocaleProvider";
import type { StatusInterval } from "@/api/models/modelStatus";
import type { StatusPeriod } from "./model";
import { StatusValue } from "./StatusValue";

export function StatusHistory({ modelName, intervals, period }: { modelName: string; intervals: readonly StatusInterval[]; period: StatusPeriod }) {
  const { t, locale } = useLocale();
  const id = useId();
  const strip = useRef<HTMLDivElement>(null);
  const slot = useRef<HTMLSpanElement>(null);
  const closeTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const [active, setActive] = useState<number | null>(null);
  const interval = active === null ? undefined : intervals[active];
  const metrics = interval?.metrics;
  const usage = metrics && "requests" in metrics ? metrics : undefined;
  const requests = usage?.requests?.toLocaleString(locale);
  const completed = usage?.completed?.toLocaleString(locale);
  const latency = usage?.latencyMs?.toLocaleString(locale, { style: "unit", unit: "millisecond", unitDisplay: "short" });
  const dated = period === "week" || !!interval && Math.floor(interval.startMs / 86400000) !== Math.floor(interval.endMs / 86400000);
  const format = new Intl.DateTimeFormat(locale, { timeZone: "UTC", hour: "2-digit", minute: "2-digit", ...(dated ? { month: "short", day: "numeric" } as const : {}) });
  const range = interval ? t("format.utc", { time: `${format.format(interval.startMs)} – ${format.format(interval.endMs)}` }) : "";
  function cancelClose() { if (closeTimer.current !== null) clearTimeout(closeTimer.current); }
  function deferClose() {
    cancelClose();
    if (document.activeElement !== strip.current) closeTimer.current = setTimeout(() => setActive(null), 120);
  }
  function selectAt(clientX: number) {
    cancelClose();
    const bounds = strip.current?.getBoundingClientRect();
    if (bounds?.width && intervals.length) setActive(Math.min(intervals.length - 1, Math.max(0, Math.floor((clientX - bounds.left) / bounds.width * intervals.length))));
  }
  useEffect(() => () => cancelClose(), []);

  return <>
    <div ref={strip} className="model-status-history" role="group" tabIndex={0} aria-label={t("modelStatus.historyFor", { name: modelName })} aria-describedby={`${id}-help${interval ? ` ${id}-tooltip` : ""}`} style={{ gridTemplateColumns: `repeat(${intervals.length || 1}, minmax(0, 1fr))` }}
      onPointerMove={event => { if (event.pointerType !== "touch") selectAt(event.clientX); }} onPointerDown={event => selectAt(event.clientX)} onPointerLeave={deferClose}
      onFocus={() => { cancelClose(); setActive(current => current ?? intervals.length - 1); }} onBlur={() => setActive(null)}
      onKeyDown={event => {
        if (event.key === "Escape") { event.preventDefault(); cancelClose(); setActive(null); }
        else if (["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) {
          event.preventDefault(); cancelClose();
          setActive(current => event.key === "Home" ? 0 : event.key === "End" ? intervals.length - 1 : Math.max(0, Math.min(intervals.length - 1, (current ?? intervals.length - 1) + (event.key === "ArrowLeft" ? -1 : 1))));
        }
      }}>
      {intervals.map((item, index) => <span key={item.startMs} ref={active === index ? slot : undefined}
        data-state={item.metrics?.state ?? "unknown"} data-active={active === index} aria-hidden="true" />)}
    </div>
    <span id={`${id}-help`} className="sr-only">{t("modelStatus.historyHelp")}</span>
    {interval && <HostedIntervalTooltip id={`${id}-tooltip`} className="model-status-tooltip" trigger={strip} interval={slot}
      setActive={setActive} onPointerEnter={cancelClose} onPointerLeave={deferClose}>
      <strong className="hosted-tooltip-heading">{range}</strong>
      <dl className="hosted-tooltip-rows">
        {usage && ([["modelStatus.requested", requests], ["modelStatus.completed", completed], ["modelStatus.latency", latency]] as const)
          .map(([label, value]) => <div key={label}><dt>{t(label)}</dt><dd>{value ??
            <><span aria-hidden="true">—</span><span className="sr-only">{t("modelStatus.noData")}</span></>}</dd></div>)}
        <div className={usage ? "sr-only" : undefined}><dt>{t("modelStatus.availability")}</dt>
          <dd>{!usage && !metrics?.monitoredMs ? t("modelStatus.noData") : <StatusValue metric="availability" values={metrics} interval />}</dd></div>
      </dl>
    </HostedIntervalTooltip>}
  </>;
}
