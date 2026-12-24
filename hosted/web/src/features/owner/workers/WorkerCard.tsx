import { useId, useRef, useState } from "react";
import type { ConnectionStatusTone } from "@shared/connections/connectionStatus";
import type { Change, ExecutorLoad, HostStats, readWorkers, WorkerNode } from "@/api/owner/workers";
import { ChevronDown, Download, LogOut, Pencil, Server } from "@/components/Icons";
import { ResourceMenu, type ResourceAction } from "@/components/ResourceMenu";
import "@/components/owner-switch.css";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { ResourceCardHeading } from "../connections/ResourceCardControls";
import { ResourceMeterTrack } from "../connections/ResourceMeterTrack";
import { WorkerDetails, WorkerUptime } from "./WorkerDetails";
import "../connections/owner-resource-cards.css";

function workerStatus(node?: WorkerNode): [MessageKey, ConnectionStatusTone] {
  if (!node) return ["workers.online", "ready"];
  if (node.pending) return ["workers.waiting", "info"];
  if (!node.enabled) return node.stats?.active ? ["workers.draining", "warning"] : ["connections.paused", "disabled"];
  if (!node.online) return ["workers.offline", "error"];
  if (node.updating) return ["workers.updating", "info"];
  if (!node.stats) return ["workers.waiting", "info"];
  return node.stats.active < node.stats.capacity ? ["workers.online", "ready"] : ["workers.busy", "warning"];
}

function LoadMeter({ label, percent, hint, warn, stop }: {
  label: string; percent: number | null | undefined; hint: string | undefined; warn: number; stop: number;
}) {
  const level = percent == null ? "unknown" : percent >= stop ? "critical" : percent >= warn ? "low" : "normal";
  return <div className="owner-quota-meter" data-level={level} tabIndex={hint ? 0 : undefined}
    data-relay-tooltip={hint} data-relay-tooltip-press={hint ? "hold" : undefined}>
    <span>{label}</span><strong>{percent == null ? "—" : `${percent}%`}</strong>
    {percent == null ? <div className="owner-quota-track" /> :
      <ResourceMeterTrack label={label} percent={percent} text={`${percent}%`} />}
  </div>;
}

function WorkerSummary({ host, node, load }: { host: HostStats | null; node: WorkerNode | undefined; load: ExecutorLoad }) {
  const { t, locale } = useLocale();
  const memory = host?.ram_mib
    ? t("workers.gib", { value: (host.ram_mib / 1024).toLocaleString(locale, { maximumFractionDigits: 1 }) }) : undefined;
  return <>
    <div className="owner-account-quota">
      <LoadMeter label={t("workers.cpu")} percent={host?.cpu} warn={85} stop={98}
        hint={host?.cores ? `${t("workers.cores")}: ${host.cores}` : undefined} />
      <LoadMeter label={t("workers.memory")} percent={host?.memory} warn={90} stop={95}
        hint={memory && `${t("workers.memory")}: ${memory}`} />
    </div>
    <dl className="owner-account-values">
      {node ? <TaskValues node={node} /> : load ? <>
        <div data-relay-tooltip={t("workers.autoHint")} tabIndex={0}>
          <dt>{t("workers.requests")}</dt><dd>{load.active} / {load.capacity}</dd>
        </div>
        <div><dt>{t("workers.queue")}</dt><dd>{load.waiting}</dd></div>
        <WorkerUptime host={host} />
      </> : <>
        <div><dt>{t("workers.cores")}</dt><dd>{host?.cores || "—"}</dd></div>
        <div><dt>{t("workers.memory")}</dt><dd>{memory ?? "—"}</dd></div>
        <WorkerUptime host={host} />
      </>}
    </dl>
  </>;
}

function TaskValues({ node }: { node: WorkerNode }) {
  const { t } = useLocale();
  const s = node.stats;
  // A reduced limit does not interrupt tasks already in progress.
  const limit = node.enabled && !node.updating && s ? s.capacity : 0;
  return <>
    <div data-relay-tooltip={s ? `${t("workers.capacity")}: ${limit}` : undefined}
      data-relay-tooltip-press={s ? "hold" : undefined} tabIndex={s ? 0 : undefined}>
      <dt>{t("workers.active")}</dt><dd>{s?.active ?? "—"}{s && limit > 0 && s.active <= limit && ` / ${limit}`}</dd>
    </div>
    <div><dt>{t("workers.streams")}</dt><dd>{s?.streams ?? "—"}</dd></div>
    <div><dt>{t("workers.link")}</dt><dd>{s ? `${s.latency_ms} ${t("workers.ms")}` : "—"}</dd></div>
  </>;
}

type WorkerProps = {
  node: WorkerNode; busy: boolean; failed: boolean; toggling: boolean; canUpdate: boolean;
  change: (action: Change) => void; rename: () => void; remove: () => void;
};

function WorkerControls({ node, busy, failed, toggling, canUpdate, change, rename, remove }: WorkerProps) {
  const { t } = useLocale();
  const blocked = busy || failed;
  const enabled = toggling ? !node.enabled : node.enabled;
  const hint = t(enabled ? "workers.pauseHint" : "connections.resume");
  const actions: ResourceAction[] = [];
  if (!node.pending) {
    actions.push({ label: t("workers.rename"), icon: <Pencil aria-hidden />, dialog: true, disabled: blocked, run: rename });
    if (canUpdate) actions.push({ label: t("workers.update"), icon: <Download aria-hidden />, disabled: blocked,
      run: () => change({ action: "update", node }) });
  }
  actions.push({ label: t("workers.remove"), icon: <LogOut aria-hidden />, danger: true, dialog: true, disabled: blocked, run: remove });
  return <>
    <ResourceMenu name={node.label} actions={actions} />
    {!node.pending && <label className="owner-switch-target" data-relay-tooltip={hint}>
      <input type="checkbox" role="switch" className="owner-member-switch" checked={enabled}
        aria-label={t("workers.toggle", { name: node.label })} aria-description={hint}
        aria-busy={toggling || undefined} aria-disabled={blocked || undefined}
        onChange={() => { if (!blocked) change({ action: node.enabled ? "pause" : "resume", node }); }} />
    </label>}
  </>;
}

type CardProps = { primary: Awaited<ReturnType<typeof readWorkers>>["primary"] } | WorkerProps;

export function WorkerCard(props: CardProps) {
  const { t } = useLocale();
  const [expanded, setExpanded] = useState(false);
  const detailsId = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const node = "node" in props ? props.node : undefined;
  const host = "primary" in props ? props.primary.host : props.node.stats;
  const version = "primary" in props ? props.primary.version : props.node.stats?.version;
  const build = version ? t("workers.version", { version }) : node?.build && t("workers.build", { build: node.build.slice(0, 10) });
  const name = node?.label ?? t("workers.primary");
  const load = "primary" in props ? props.primary.load : null;
  const [status, tone] = load && load.active >= load.capacity
    ? ["workers.busy", "warning"] as const : workerStatus(node);
  return <article className="owner-resource-card worker-card" aria-label={name} data-status={tone}
    onKeyDown={event => {
      if (event.key !== "Escape" || event.defaultPrevented || !expanded || !event.currentTarget.contains(event.target as Node)) return;
      setExpanded(false);
      trigger.current?.focus({ preventScroll: true });
    }}>
    <div className="worker-summary" onClick={event => {
      if (node?.pending || !(event.target instanceof Element) || event.target.closest("button, label, input, .owner-resource-header-actions")) return;
      setExpanded(open => !open);
    }}>
      <ResourceCardHeading name={name} tone={tone} icon={<Server aria-hidden="true" />}
        titleControl={!node?.pending && <button ref={trigger} className="worker-open" type="button"
          aria-label={t("workers.details", { name })} aria-expanded={expanded} aria-controls={detailsId}
          data-relay-tooltip={build ? `${name} · ${build}` : name} data-relay-tooltip-press="hold"
          onClick={() => setExpanded(open => !open)}>
          <span>{name}</span><ChevronDown aria-hidden="true" />
        </button>}
        meta={<span>{t(status)}</span>} actions={"node" in props && <WorkerControls {...props} />} />
      <WorkerSummary host={host} node={node} load={load} />
    </div>
    {!node?.pending && <div id={detailsId} className="worker-details" inert={!expanded} data-expanded={expanded}>
      <div className="worker-details-clip">
        {"node" in props
          ? <WorkerDetails node={props.node} disabled={props.failed || !expanded} busy={props.busy} change={props.change} />
          : <WorkerDetails primary={host} load={load} />}
      </div>
    </div>}
  </article>;
}
