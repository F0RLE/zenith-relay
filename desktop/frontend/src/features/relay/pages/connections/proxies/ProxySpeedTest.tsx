import type { ReactNode } from "react";
import { Gauge, Loader } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { IconButton } from "@/features/relay/components/Ui";
import { useMeasurement, type ProxyMeasurements } from "./proxyMeasurements";
import { latencyChange, speedError, speedText } from "./SpeedGraphs";

export function ProxySpeedTest({ proxyId, store, onOpen, disabled, children }: {
  proxyId: string;
  store: ProxyMeasurements;
  onOpen: () => void;
  disabled: boolean;
  children: (action: ReactNode, value: ReactNode) => ReactNode;
}) {
  const { t, i18n } = useTranslation();
  const { job, result } = useMeasurement(store, proxyId) ?? {};
  const sample = job ? job.progress : result;
  const speed = job ? sample?.rates.at(-1)?.[1] : sample?.downloadMbps;
  const valid = !sample?.errorCode && speed != null && Number.isFinite(speed) && speed > 0;
  const state = job ? job.progress ? "pending" : "queued" : result ? valid ? "success" : "error" : "idle";
  const title = valid ? speedText(speed, t, i18n.language)
    : job ? t(job.progress ? "proxies.speedTesting" : "proxies.speedQueued")
    : result ? speedError(result.errorCode, t) : t("proxies.testSpeed");
  return children(<IconButton
    className="proxy-speed-test"
    label={t("proxies.testSpeed")}
    title={title}
    icon={state === "pending" ? <Loader className="spin" aria-hidden /> : <Gauge aria-hidden />}
    aria-busy={Boolean(job)}
    aria-haspopup="dialog"
    disabled={disabled}
    data-state={state}
    onClick={onOpen}
  />, <button type="button" className="proxy-speed-value" data-state={state} data-relay-tooltip={title}
    aria-label={valid ? title : t("proxies.diagnostics.speed")} aria-haspopup="dialog" onClick={onOpen}>
    <span>{job || valid ? title : result ? t(result.errorCode === "proxy_speed_short" ? "proxies.diagnostics.short" : "proxies.speedFailed") : "—"}</span>
    {valid && result && latencyChange(result, t)}
  </button>);
}
