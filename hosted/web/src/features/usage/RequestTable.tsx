import { memo, useMemo, type ReactNode } from "react";
import { sameSnapshot } from "@shared/collections/sameSnapshot";
import { useLocale } from "@/i18n/LocaleProvider";
import { useFormatters } from "@/i18n/format";
import type { MessageKey } from "@/i18n/types";
import type { Reasoning } from "./model";
import type { UsageReceipt } from "./receipt";
import { ReasoningValue, RequestStatusIcon, type RequestTone } from "./RequestIndicators";
import "./usage-lists.css";

const columns = [
  ["time", "common.time"], ["status", "common.status"], ["model", "common.model"], ["reasoning", "request.reasoning"],
  ["protocol", "common.protocol"], ["tier", "usage.requestSpeed"], ["key", "common.apiKey"], ["timing", "usage.firstTotal"],
  ["speed", "usage.speed"], ["tokens", "common.tokens"], ["cost", "usage.cost"], ["request", "common.details"],
] as const;

export type RequestRow = {
  id: string;
  startedAt: string;
  model: string;
  tone: RequestTone;
  status: MessageKey;
  reasoning?: Reasoning;
  protocol?: string;
  transport?: string;
  tier?: string;
  speed?: number | null;
  sourceName?: string | null;
  keyName: string;
  keyHint: string;
  firstTokenMs: number | null;
  elapsedMs: number | null;
  tokens: number | bigint | null;
  charge: bigint | null;
  accounting: UsageReceipt["accounting"];
  hold: bigint | null;
};

export type RequestTableLayout = "extended" | "owner";

export function RequestTable({ rows, action, layout = "extended" }: {
  rows: readonly RequestRow[]; layout?: RequestTableLayout; action: (id: string) => ReactNode;
}) {
  const { t, locale } = useLocale();
  const date = useMemo(() => new Intl.DateTimeFormat(locale, { timeZone: "UTC", dateStyle: "short" }), [locale]);
  const clock = useMemo(() => new Intl.DateTimeFormat(locale, { timeZone: "UTC", timeStyle: "medium", hourCycle: "h23" }), [locale]);
  const owner = layout === "owner";
  const visible = owner ? columns.filter(([id]) => id !== "reasoning" && id !== "protocol" && id !== "tier") : columns;
  return <table className="request-table" data-layout={layout}>
    <colgroup>{visible.map(([id]) => <col key={id} data-column={id} />)}</colgroup>
    <thead><tr>{visible.map(([id, title]) => <th key={id} scope="col" data-column={id}>
      {id === "request" ? <span className="sr-only">{t(title)}</span> : t(owner && id === "key" ? "ownerUsage.source" : title)}
    </th>)}</tr></thead>
    <tbody>{rows.map(row => <tr key={row.id}>
      <RequestCells row={row} date={date} clock={clock} owner={owner} />
      <td data-column="request">{action(row.id)}</td>
    </tr>)}</tbody>
  </table>;
}

// The action must always follow the current report, even for an unchanged row.
const RequestCells = memo(function RequestCells({ row, date, clock, owner }: {
  row: RequestRow; date: Intl.DateTimeFormat; clock: Intl.DateTimeFormat; owner: boolean;
}) {
  const { t } = useLocale();
  const { formatDuration, formatSpeed, formatCompact, formatTime, formatUsd } = useFormatters();
  const durationUnit = owner ? "narrow" : "short";
  const startedAt = new Date(row.startedAt);
  const reasoning = row.reasoning;
  const hasEffort = reasoning && [reasoning.requested, reasoning.effective]
    .some(effort => effort !== null && effort !== "reasoning.notRequested");
  const keyHint = row.keyName.length > 24 ? `${row.keyName} · ${row.keyHint}` : row.keyHint;
  const keyIdentity = row.keyName === row.keyHint ? row.keyHint : `${row.keyName} · ${row.keyHint}`;
  const held = row.charge === null && row.hold !== null ? `${t("receipt.hold")}: ${formatUsd(row.hold)}` : undefined;
  const calculating = row.accounting === "pending" || row.tone === "completed";
  return <>
    <td data-column="time" data-label={t("usage.timeUtc")}><time dateTime={row.startedAt}
      data-relay-tooltip={t("format.utc", { time: formatTime(row.startedAt) })}>
      <span>{date.format(startedAt)}</span>{" "}<span>{clock.format(startedAt)}</span></time></td>
    <td data-column="status"><RequestStatusIcon status={row.tone} label={t(row.status)} /></td>
    <td data-column="model"><code className="model-name" data-relay-tooltip={row.model.length > 24 ? row.model : undefined}
      tabIndex={row.model.length > 24 ? 0 : undefined}>{row.model}</code></td>
    {!owner && <td data-column="reasoning" data-label={hasEffort ? t("request.reasoning") : undefined}>
      {reasoning ? <ReasoningValue reasoning={reasoning} /> : "—"}</td>}
    {!owner && <><td data-column="protocol">
      {row.protocol ? <code data-relay-tooltip={row.transport} tabIndex={row.transport ? 0 : undefined}>{row.protocol}</code> : "—"}
    </td><td data-column="tier">{row.tier ?? "—"}</td></>}
    <td data-column="key" data-label={t(owner ? "ownerUsage.source" : "common.apiKey")}
      data-relay-tooltip={owner ? `${row.sourceName ? `${row.sourceName} · ` : ""}${t("common.apiKey")}: ${keyIdentity}` : keyHint} tabIndex={0}>
      <span className="request-key-name">{owner ? row.sourceName ?? "—" : row.keyName}</span>
    </td>
    <td data-column="timing" data-label={t("usage.firstTotal")}>{row.elapsedMs === null
      ? row.tone === "running" ? t("usage.inProgress") : "—"
      : `${formatDuration(row.firstTokenMs, 2, durationUnit)} / ${formatDuration(row.elapsedMs, 2, durationUnit)}`}</td>
    <td data-column="speed">{formatSpeed(row.speed ?? null)}</td>
    <td data-column="tokens" data-label={t("common.tokens")}>{row.tokens === null
      ? <span aria-label={t("usage.tokenCountNotReceivedYet")}>—</span> : formatCompact(row.tokens)}</td>
    <td data-column="cost" data-label={t("usage.cost")} className={row.charge === null ? "pending-text" : undefined}
      tabIndex={held ? 0 : -1} data-relay-tooltip={held} aria-description={held}>
      {row.charge === null ? t(calculating ? "usage.calculating" : "usage.reserved") : formatUsd(row.charge)}
    </td>
  </>;
}, (a, b) => a.date === b.date && a.clock === b.clock && a.owner === b.owner && sameSnapshot(a.row, b.row));
