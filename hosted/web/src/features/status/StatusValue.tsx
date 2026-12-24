import { currentStates, statusStates, type CurrentStatus, type StatusValues } from "@/api/models/modelStatus";
import { useLocale } from "@/i18n/LocaleProvider";

export type StatusMetric = "availability" | "coverage" | "requests" | "latency" | "cache";

export function CurrentCondition({ current }: { current: CurrentStatus }) {
  const { t, locale } = useLocale();
  const { state, observedUntilMs } = current;
  return <span className="model-status-condition" data-state={state}>
    <span>{t(currentStates[state])}</span>
    {observedUntilMs !== null && <time dateTime={new Date(observedUntilMs).toISOString()}>
      {new Date(observedUntilMs).toLocaleString(locale, { dateStyle: "short", timeStyle: "short" })}
    </time>}
  </span>;
}

export function StatusValue({ metric, values, interval = false }: { metric: StatusMetric; values: StatusValues | undefined; interval?: boolean }) {
  const { t, locale } = useLocale();
  const percent = (n: number) => n.toLocaleString(locale, { style: "percent", maximumFractionDigits: 2 });
  let value: string | undefined;
  let detail: string | undefined;
  if (values && (metric === "availability" || metric === "coverage")) {
    const { state, monitoredMs, operationalMs, spanMs } = values;
    if (metric === "coverage" && spanMs > 0) value = percent(monitoredMs / spanMs);
    else if (monitoredMs > 0) {
      value = interval ? t(state === "unknown" ? "modelStatus.partial" : statusStates[state]) : percent(operationalMs / monitoredMs);
      if (monitoredMs < spanMs) detail = t("modelStatus.monitored", { percent: percent(monitoredMs / spanMs) });
    }
  } else if (values && "requests" in values) {
    const { requestMs, requests, cacheBps, cacheSamples, latencyMs, latencySamples, spanMs } = values;
    const samples = (n: number, label: "modelStatus.samples" | "modelStatus.completionSamples") =>
      t(label, { known: n.toLocaleString(locale), total: (requests ?? 0).toLocaleString(locale) });
    switch (metric) {
      case "requests":
        if (requests !== null) {
          value = requests.toLocaleString(locale);
          if (requestMs < spanMs) detail = t("modelStatus.recorded", { percent: percent(requestMs / spanMs) });
        }
        break;
      case "latency":
        if (latencyMs !== null) {
          value = latencyMs.toLocaleString(locale, { style: "unit", unit: "millisecond", unitDisplay: "short" });
          detail = samples(latencySamples, "modelStatus.completionSamples");
        }
        break;
      case "cache":
        if (cacheBps !== null) {
          value = (cacheBps / 10000).toLocaleString(locale, { style: "percent", minimumFractionDigits: 2, maximumFractionDigits: 2 });
          detail = samples(cacheSamples, "modelStatus.samples");
        }
        break;
    }
  }
  if (value === undefined) return <><span aria-hidden="true">—</span><span className="sr-only">{t("modelStatus.noData")}</span></>;
  const tooltip = !interval && values && (metric !== "availability" || !("requests" in values)) ? detail : undefined;
  return <><span data-relay-tooltip={tooltip}>{value}</span>
    {detail && <small className="sr-only">{detail}</small>}</>;
}
