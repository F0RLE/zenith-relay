import { useId, useMemo, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { CircleAlert, Clock3, Gauge, Globe, Network, Play, RefreshCw, Shield, X } from "@shared/ui/Icons";
import { Tabs } from "@shared/ui/Tabs";
import { formatNumber } from "@shared/formatting/numberFormatting";
import type { ProxyPoolEntry, ProxySpeedTestResult as Sample } from "@/features/relay/api/types";
import { Button, Dialog, OptionMenu } from "@/features/relay/components/Ui";
import { formatShortDateTime } from "@/features/relay/dateFormatting";
import type { ProxyStorageRow } from "./proxyStorageModel";
import type { ProxyMeasurements } from "./proxyMeasurements";
import { latencyText, speedError, SpeedGraphs, speedText } from "./SpeedGraphs";
import { ProxyNetwork, ProxyReputation } from "./ProxyNetwork";
import "./proxy-diagnostics.css";

type Tab = "speed" | "network" | "reputation" | "history";
const d = "proxies.diagnostics.";

export default function ProxyDiagnostics({ row, entries, store, initialTab, onClose, onSelect, onCheck, disabled }: {
  row: ProxyStorageRow;
  entries: readonly ProxyPoolEntry[];
  store: ProxyMeasurements;
  initialTab: Tab;
  onClose: () => void;
  onSelect: (id: string) => void;
  onCheck: () => void;
  disabled: boolean;
}) {
  const { t, i18n } = useTranslation();
  const [tab, setTab] = useState<Tab>(initialTab);
  const [limit, setLimit] = useState(100);
  const [saved, setSaved] = useState<Sample>();
  const [compare, setCompare] = useState("");
  const panel = useId();
  const { entry } = row;
  const { readings, history, historyFailed } = useSyncExternalStore(store.subscribe, store.read);
  const { job, result, cancelled, cancelFailed } = readings.get(entry.id) ?? {};
  const waiting = job && !job.progress;
  const hasOtherJob = [...readings].some(([id, r]) => id !== entry.id && r.job);
  const records = history.filter(sample => sample.proxyId === entry.id);
  const sample = job ? job.progress : saved ?? result;
  const failed = sample?.errorCode;
  const measured = sample && formatShortDateTime(sample.measuredAtMs, i18n.language);
  const runningLabel = waiting ? t("proxies.speedQueued") : sample?.idleMs == null ? t(`${d}baseline`)
    : t(sample.elapsedMs < 2000 ? `${d}warmup` : "proxies.speedTesting");
  const options = useMemo(() => entries.map(item => ({
    value: item.id, label: item.label ? `${item.label} · ${item.endpoint}` : item.endpoint,
  })), [entries]);
  const others = useMemo(() => {
    const latest = new Map(history.map(item => [item.proxyId, item] as const).reverse());
    return options.flatMap(option => {
      const sample = latest.get(option.value);
      return option.value !== entry.id && sample ? [{ ...option, sample }] : [];
    });
  }, [options, entry.id, history]);
  const comparison = others.find(item => item.value === compare);
  const start = () => {
    setSaved(undefined);
    setCompare("");
    void store.start(entry.id, limit);
  };
  const spent = formatNumber((sample?.downloadedBytes ?? 0) / 1e6, i18n.language, { maximumFractionDigits: 1 });
  const switchProxy = (id: string) => {
    setCompare("");
    setSaved(undefined);
    onSelect(id);
  };
  const action = job ? waiting ? `${d}dequeue` : `${d}stop`
    : hasOtherJob ? `${d}enqueue` : failed ? "common.retry" : `${d}start`;
  return <Dialog className="relay-editor-dialog proxy-diagnostics" title={t(`${d}title`)}
    titleIcon={<Network aria-hidden />} onClose={onClose}
    subtitle={<OptionMenu className="proxy-selector" label={t("proxies.proxy")} value={entry.id} onChange={switchProxy}
      align="start" fitContent
      options={options}
      search={entries.length > 8 ? { label: t("common.search"), empty: t(`${d}notFound`) } : undefined} />}
    footer={tab === "speed" ? <>
      <div className="proxy-limit">
        {job ? t(`${d}spent`, { value: spent, limit: t(`${d}mb`, { value: job.limit }) }) : <>
          <span>{t(`${d}limit`)}</span>
          <OptionMenu value={String(limit)} onChange={value => setLimit(Number(value))} fitContent align="start"
            label={t(`${d}limit`)} options={[25, 100, 250].map(value => ({ value: String(value), label: t(`${d}mb`, { value }) }))} />
          <span>{t(`${d}duration`)}</span>
        </>}
      </div>
      <Button variant={job ? "secondary" : "primary"} disabled={!job && disabled} busy={job?.stopping ?? false}
        icon={job ? <X /> : failed ? <RefreshCw /> : <Play />} onClick={job ? () => void store.stop(entry.id) : start}>
        {t(action)}
      </Button>
    </> : undefined}>
    <Tabs<Tab> className="proxy-diagnostic-tabs" label={t(`${d}title`)} value={tab} onChange={setTab} panelId={panel} initialFocus
      items={[
        { id: "speed", label: t(`${d}speed`), icon: <Gauge aria-hidden /> },
        { id: "network", label: t(`${d}networkTab`), icon: <Globe aria-hidden /> },
        { id: "reputation", label: t(`${d}reputation`), icon: <Shield aria-hidden /> },
        { id: "history", label: t(`${d}history`), icon: <Clock3 aria-hidden /> },
      ]} />
    <div className="proxy-diagnostic-panel" role="tabpanel" id={panel} aria-labelledby={`${panel}-${tab}`} tabIndex={0}>
      {tab === "speed" && <>
        {sample?.downloadedBytes && sample.rates.length ? <>
          <div className="proxy-diagnostic-line">
            <span className="proxy-measure-meta"><Clock3 aria-hidden />
              {job ? runningLabel : measured}
              {` · ${t(`${d}seconds`, { value: formatNumber(sample.elapsedMs / 1000, i18n.language, { maximumFractionDigits: 1 }) })}`}
              {!job && ` · ${t(`${d}mb`, { value: spent })}`}
            </span>
            {comparison ? <Button icon={<X />} onClick={() => setCompare("")}>{t(`${d}removeComparison`)}</Button> :
              !job && sample.downloadMbps && others.length > 0 ? <OptionMenu
                className="proxy-compare" label={t(`${d}compare`)} value="" fitContent
                onChange={setCompare} options={[{ value: "", label: t(`${d}compare`) }, ...others]} /> : null}
          </div>
          <SpeedGraphs sample={sample} running={Boolean(job)} comparison={comparison} limit={limit}
            cancelled={Boolean(cancelled && !saved)} previous={records[0]} />
        </> : <div className="proxy-test-state" role="status">
          <strong data-warn={Boolean(failed)}>
            {failed ? <CircleAlert aria-hidden /> : <Gauge aria-hidden />}
            {failed ? speedError(failed, t) : job ? runningLabel : t(cancelled ? `${d}cancelled` : `${d}intro`)}
          </strong>
          <small>
            {failed ? `Cloudflare · ${measured}` : t(`${d}warmupDuration`)}
            {sample?.idleMs != null && ` · ${t(`${d}response`)}: ${t("proxies.latency", { ms: sample.idleMs })}`}
          </small>
        </div>}
        {cancelFailed && <p className="error-text" role="alert">{t(`${d}cancelFailed`)}</p>}
      </>}
      {tab === "network" && <ProxyNetwork row={row} onCheck={onCheck} disabled={disabled} />}
      <ProxyReputation key={`${entry.id}:${row.lastCheck?.ip ?? ""}`} row={row} visible={tab === "reputation"}
        onCheck={onCheck} disabled={disabled} />
      {tab === "history" && <History row={row} records={records} disabled={Boolean(job)}
        onShow={item => { setSaved(item); setCompare(""); setTab("speed"); }} />}
      {(tab === "speed" || tab === "history") && (historyFailed || result?.historyUnavailable) &&
        <p className="warning-text" role="status">{t(`${d}historyFailed`)}</p>}
    </div>
  </Dialog>;
}

function History({ row, records, disabled, onShow }: {
  row: ProxyStorageRow; records: Sample[]; disabled: boolean; onShow: (item: Sample) => void;
}) {
  const { t, i18n } = useTranslation();
  const check = row.lastCheck;
  const checks = check?.recentChecks?.length ? check.recentChecks : !check ? [] :
    [check.errorCode === "proxy_check_timeout" ? "timeout" : check.errorCode ? "failed" : "success"];
  return <>
    <div className="proxy-diagnostic-line">
      <strong>{t(`${d}checks`)}</strong>
      {checks.length > 0 && t(`${d}success`, { ok: checks.filter(c => c === "success").length, total: checks.length })}
    </div>
    <div className="proxy-check-bars" aria-hidden>{checks.map((state, i) => <span key={i} data-state={state} />)}</div>
    <div className="proxy-diagnostic-line proxy-check-time">
        {check ? <><span>{checks.includes("timeout") && t(`${d}timeouts`, { value: checks.filter(c => c === "timeout").length })}</span>
        {t("proxies.checkedAt", { time: formatShortDateTime(check.checkedAtMs, i18n.language) })}</> : t("proxies.notChecked")}
    </div>
    <strong>{t(`${d}saved`)}</strong>
    {records.length ? records.map(item => <button type="button" className="proxy-record" key={item.measuredAtMs}
      disabled={disabled} onClick={() => onShow(item)}>
      <span>{formatShortDateTime(item.measuredAtMs, i18n.language)}
        <small>{t(`${d}mb`, { value: formatNumber(item.downloadedBytes / 1e6, i18n.language, { maximumFractionDigits: 1 }) })}</small>
      </span>
      <span>{speedText(item.downloadMbps, t, i18n.language)}<small>{t(`${d}download`)}</small></span>
      <span>{latencyText(item)}<small>HTTPS · {t(`${d}ms`)}</small></span>
    </button>) : <p>{t(`${d}notMeasured`)}</p>}
  </>;
}
