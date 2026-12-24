import { useEffect, useState } from "react";
import type { Change, ExecutorLoad, HostStats, WorkerNode } from "@/api/owner/workers";
import { ArrowDown, ArrowUp } from "@/components/Icons";
import { OptionMenu } from "@/components/OptionMenu";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { ownerRemainingTime } from "../accounts/accountPresentation";

type Settings = { node: WorkerNode; disabled: boolean; busy: boolean; change: (action: Change) => void };

function WorkerLimit({ node, disabled, busy, change }: Settings) {
  const { t } = useLocale();
  // A fresh sample is fine, but a choice made against an older policy must not overwrite it.
  const [editing, setEditing] = useState<string>();
  const stale = editing !== undefined && editing !== node.revision;
  useEffect(() => { if (disabled || busy) setEditing(undefined); }, [disabled, busy]);
  const maximum = node.stats?.max_slots;
  const hint = [maximum && t("workers.maximum", { count: maximum }),
    t(node.automatic ? "workers.autoHint" : "workers.limitHint")].filter(Boolean).join(" ");
  const value = node.automatic ? "auto" : String(node.slots);
  const options = [{ value: "auto", label: t("workers.auto") },
    ...Array.from({ length: maximum ?? 32 }, (_, i) => ({ value: String(i + 1), label: String(i + 1) }))];
  // Keep an existing ceiling visible if this machine now reports fewer slots.
  if (!node.automatic && maximum && node.slots > maximum) options.push({ value, label: value });
  return <>
    <div className="worker-limit">
      <span>{t("workers.slots")}</span>
      <OptionMenu label={t("workers.slots")} value={value} options={options} busy={busy} disabled={disabled}
        tooltip={hint} tooltipOnHold open={editing !== undefined && !disabled && !stale}
        onOpenChange={open => setEditing(open ? node.revision : undefined)}
        onChange={next => {
          if (disabled || busy || editing !== node.revision || next === value) return;
          change(next === "auto" ? { action: "auto", node } : { action: "resize", node, slots: Number(next) });
        }} />
    </div>
    {stale && <FailureNotice message={t("workers.changed")} />}
  </>;
}

export function WorkerUptime({ host }: { host: HostStats | null }) {
  const { t, locale } = useLocale();
  const seconds = host?.uptime_s;
  const uptime = seconds != null && seconds >= 86_400
    ? `${t("duration.days", { count: Math.floor(seconds / 86_400) })} ${t("duration.hours", { count: Math.floor(seconds / 3600) % 24 })}`
    : ownerRemainingTime(seconds == null ? null : seconds * 1000, 0, locale);
  return <div><dt>{t("workers.uptime")}</dt><dd>{uptime}</dd></div>;
}

function Network({ host }: { host: HostStats | null }) {
  const { t, locale } = useLocale();
  function rate(bps: number | null | undefined) {
    if (bps == null) return "—";
    if (bps > 0 && bps < 50_000) return `<${(0.1).toLocaleString(locale)}`;
    return (bps / 1e6).toLocaleString(locale, { maximumFractionDigits: 1 });
  }
  return <div>
    <dt>{t("workers.network")}</dt>
    <dd className="worker-rate">
      {host?.rx_bps == null && host?.tx_bps == null ? "—" : <>
        <span><ArrowDown aria-hidden="true" /><span className="sr-only">{t("workers.receive")}: </span>{rate(host?.rx_bps)}</span>
        <span><ArrowUp aria-hidden="true" /><span className="sr-only">{t("workers.send")}: </span>{rate(host?.tx_bps)}</span>
        {t("workers.mbps")}
      </>}
    </dd>
  </div>;
}

export function WorkerDetails(props: Settings | { primary: HostStats | null; load: ExecutorLoad }) {
  const { t, locale } = useLocale();
  const host = "primary" in props ? props.primary : props.node.stats;
  const stats = "node" in props && props.node.stats;
  return <div className="worker-detail-body">
    {"node" in props && <WorkerLimit {...props} />}
    {("primary" in props || stats) && <dl className="worker-counters">
      <Network host={host} />
      {"primary" in props && props.load && <>
        <div><dt>{t("workers.cores")}</dt><dd>{host?.cores || "—"}</dd></div>
        <div><dt>{t("workers.memory")}</dt><dd>{host?.ram_mib
          ? t("workers.gib", { value: (host.ram_mib / 1024).toLocaleString(locale, { maximumFractionDigits: 1 }) }) : "—"}</dd></div>
        {props.load.storage != null && <div><dt>{t("workers.freeDisk")}</dt>
          <dd>{t("workers.gib", { value: (props.load.storage / 1024).toLocaleString(locale, { maximumFractionDigits: 1 }) })}</dd></div>}
      </>}
      {stats && <>
        <WorkerUptime host={stats} />
        <div><dt>{t("workers.completed")}</dt><dd>{stats.completed.toLocaleString(locale)}</dd></div>
        <div><dt>{t("workers.interrupted")}</dt><dd>{stats.failed.toLocaleString(locale)}</dd></div>
      </>}
    </dl>}
  </div>;
}
