import { useEffect, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { RefreshCw } from "@shared/ui/Icons";
import { relayCommands } from "@/features/relay/api/commands";
import type { ProxyReputationReport as Report, ProxyReputationSource as Source } from "@/features/relay/api/types";
import { Button, OptionMenu, SecretField } from "@/features/relay/components/Ui";
import { formatShortDateTime } from "@/features/relay/dateFormatting";
import type { ProxyStorageRow } from "./proxyStorageModel";
import { proxyCheckPresentation } from "./proxyCheckPresentation";
import { utcOffset } from "./proxyMeasurements";

type Props = { row: ProxyStorageRow; onCheck: () => void; disabled: boolean };
const d = "proxies.diagnostics.";
const sources = { spamhaus: "Spamhaus DROP", abuseIpdb: "AbuseIPDB", crowdSec: "CrowdSec CTI" };
const sourceIds = Object.keys(sources) as Source[];

function DataRow({ name, value, detail }: { name: string; value: ReactNode; detail?: ReactNode }) {
  return <div><dt>{name}</dt><dd>{value || "—"}{detail && <small>{detail}</small>}</dd></div>;
}

function CheckButton({ row, onCheck, disabled }: Props) {
  const { t } = useTranslation();
  return <Button disabled={disabled} busy={row.pending} icon={<RefreshCw />} onClick={onCheck}>
    {t("proxies.testConnection")}
  </Button>;
}

export function ProxyNetwork(props: Props) {
  const { t, i18n } = useTranslation();
  const { lastCheck: check, pending } = props.row;
  const { state, success, Icon, label, location, checkedAt, error, locationError } =
    proxyCheckPresentation(check, pending, i18n.language, t);
  const network = check?.network;
  const secondary = check?.ipv4 !== check?.ip ? check?.ipv4 : check?.ipv6;
  return <>
    <div className="proxy-diagnostic-line">
      <div>
        <strong className={state === "failed" ? "error-text" : state === "success" ? "success-text" : ""}>
          <Icon className={pending ? "spin" : undefined} aria-hidden />{label}
        </strong>
        {checkedAt && <small>{checkedAt}</small>}
      </div>
      <CheckButton {...props} />
    </div>
    {error && <p className="error-text" role="alert">{error}</p>}
    {success && check && <dl className="proxy-data">
      <DataRow name={t(`${d}exit`)} value={check.ip} detail={`Cloudflare · ${check.ip?.includes(":") ? "IPv6" : "IPv4"}`} />
      {secondary && <DataRow name={secondary.includes(":") ? "IPv6" : "IPv4"} value={secondary} detail="ipify" />}
      <DataRow name={t(`${d}location`)} value={location || t("proxies.geoUnknown")}
        detail={check.locationSource === "ipwhois" ? "ipwho.is" : check.locationSource === "cloudflare" ? "Cloudflare" : null} />
      <DataRow name={t(`${d}zone`)} value={check.timezone} detail={utcOffset(check.timezone, check.checkedAtMs)} />
      <DataRow name={t(`${d}operator`)} value={network?.org || network?.isp}
        detail={[network?.asn ? `AS${network.asn}` : "", network?.isp !== network?.org && network?.org ? network.isp : null, network && "ipwho.is"].filter(Boolean).join(" · ")} />
      <DataRow name={t(`${d}response`)} value={t("proxies.latency", { ms: check.elapsedMs })} />
    </dl>}
    {locationError && <p className="warning-text">{locationError}</p>}
    {check?.secondaryCheckError && <p>{t(`${d}secondaryFailed`)}</p>}
  </>;
}

export function ProxyReputation({ visible, ...props }: Props & { visible: boolean }) {
  const { t, i18n } = useTranslation();
  const { entry, lastCheck: check } = props.row;
  const [selected, select] = useState("");
  const [reports, setReports] = useState<Record<string, Report>>({});
  const [active, setActive] = useState<Source | null>(null);
  const [pending, setPending] = useState(false);
  const [now, setNow] = useState(Date.now);
  const expires = (check?.checkedAtMs ?? 0) + 900_000;
  useEffect(() => {
    setActive(null);
    if (!visible) return;
    setNow(Date.now());
    const until = expires - Date.now();
    if (until <= 0 || until > 900_000) return;
    const timer = window.setTimeout(() => setNow(Date.now()), until + 1);
    return () => window.clearTimeout(timer);
  }, [visible, expires]);
  if (!visible) return null;
  if (!check?.ip || check.errorCode || now >= expires || check.checkedAtMs > now) {
    return <div className="proxy-diagnostic-line"><span>{t(`${d}refreshFirst`)}</span><CheckButton {...props} /></div>;
  }
  const ips = [...new Set([check.ip, check.ipv4, check.ipv6].filter((ip): ip is string => Boolean(ip)))];
  const ip = ips.includes(selected) ? selected : check.ip;
  const reportFor = (source: Source) => reports[`${ip}/${source}`];
  const count = sourceIds.map(reportFor).filter(report => report && report.kind !== "error").length;
  const disabled = pending || props.disabled || props.row.pending;
  const lookup = async (source: Source, apiKey: string) => {
    if (pending) return;
    setPending(true);
    setActive(null);
    let report: Report;
    try {
      report = await relayCommands.checkProxyReputation({ proxyId: entry.id, ip, source,
        ...(source !== "spamhaus" && { apiKey }) });
      if (report.ip !== ip || report.source !== source) throw new Error();
    } catch {
      report = { source, ip, checkedAtMs: Date.now(), kind: "error", code: "refresh" };
    }
    setReports(previous => ({ ...previous, [`${ip}/${source}`]: report }));
    setPending(false);
  };
  return <>
    <div className="proxy-diagnostic-line">
      {ips.length === 1 ? <strong>{ip}</strong> : <OptionMenu label={t(`${d}exit`)} fitContent align="start"
        value={ip} options={ips.map(value => ({ value, label: value }))} disabled={pending}
        onChange={value => { setActive(null); select(value); }} />}
      <span role="status">{pending ? t("proxies.checking") : t(`${d}coverage`, { value: count, total: sourceIds.length })}</span>
    </div>
    {sourceIds.map(source => {
      const report = reportFor(source);
      const open = active === source;
      const action = t(open ? "common.cancel" : `${d}check`);
      return <section className="proxy-evidence" key={source}>
        <div>
          <strong>{sources[source]}</strong>
          {report && <small>{formatShortDateTime(report.checkedAtMs, i18n.language)}</small>}
        </div>
        {report ? <Evidence report={report} /> : <span>{t(`${d}${source}`)}</span>}
        <Button disabled={disabled} aria-expanded={open}
          aria-label={`${action}: ${sources[source]}`} onClick={() => setActive(open ? null : source)}>
          {action}
        </Button>
        {open && <Consent key={ip} source={source} ip={ip} disabled={disabled} onLookup={key => void lookup(source, key)} />}
      </section>;
    })}
    <p>{t(`${d}limits`)}</p>
  </>;
}

function Consent({ source, ip, disabled, onLookup }: {
  source: Source; ip: string; disabled: boolean; onLookup: (key: string) => void;
}) {
  const { t } = useTranslation();
  const [key, setKey] = useState("");
  const local = source === "spamhaus";
  return <form className="proxy-consent" onSubmit={event => {
    event.preventDefault();
    if (!disabled && (local || key.trim())) onLookup(key.trim());
  }}>
    {local ? <small>{t(`${d}dropNotice`)}</small> :
      <SecretField label={t(`${d}key`, { source: sources[source] })} value={key} onChange={setKey} copyable={false}
        placeholder={source === "crowdSec" ? "Settings → CTI API Keys" : ""} />}
    <Button type="submit" variant="primary" disabled={disabled || (!local && !key.trim())}>{t(`${d}confirm`)}</Button>
    {!local && <small>{t(`${d}keyNotice`, { source: sources[source], ip })}</small>}
  </form>;
}

function Evidence({ report }: { report: Report }) {
  const { t, i18n } = useTranslation();
  const date = (label: string, ms: number | null) => ms == null ? null :
    <small>{t(`${d}${label}`, { time: formatShortDateTime(ms, i18n.language) })}</small>;
  return <div role="status">
    {report.kind === "error" ? <span className="warning-text">{t(`${d}errors.${report.code}`, { defaultValue: t(`${d}errors.unavailable`) })}</span>
      : report.kind === "range" ? <>
        <strong className={report.cidr ? "error-text" : ""}>{report.cidr ? t(`${d}listed`, { cidr: report.cidr }) : t(`${d}notListed`)}</strong>
        <small>{t(`${d}published`, { time: formatShortDateTime(report.publishedAtMs, i18n.language) })} · {report.copyright}</small>
      </> : report.kind === "reports" ? <>
        <strong className={report.reports ? "warning-text" : ""}>{t(report.reports ? `${d}reports` : `${d}noReports`, { value: report.reports, users: report.reporters })}</strong>
        {(report.usage || report.isp) && <small>{[report.usage, report.isp].filter(Boolean).join(" · ")}</small>}
        {date("lastReport", report.lastReportMs)}
      </> : <>
        <strong className={["malicious", "suspicious"].includes(report.reputation) ? "warning-text" : ""}>
          {t(`${d}verdicts.${report.reputation}`)}
        </strong>
        {report.behaviors.length > 0 && <small>{report.behaviors.join(" · ")}</small>}
        {date("firstSeen", report.firstSeenMs)}
        {date("lastSeen", report.lastSeenMs)}
      </>}
  </div>;
}
