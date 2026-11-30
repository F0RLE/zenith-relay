import { useMemo, type ReactNode } from "react";
import { useLocale } from "../../i18n/LocaleProvider";
import { useFormatters } from "../../i18n/format";
import type { MessageKey } from "../../i18n/types";
import type { RequestRecord } from "./model";
import { ReasoningValue, RequestStatusIcon, type RequestTone } from "./RequestIndicators";
import "./usage-lists.css";

const columns = [
  ["time", "common.time"], ["status", "common.status"], ["model", "common.model"], ["reasoning", "request.reasoning"],
  ["protocol", "common.protocol", true], ["tier", "usage.requestSpeed", true], ["key", "common.apiKey"], ["timing", "usage.firstTotal"],
  ["speed", "usage.speed", true], ["tokens", "common.tokens"], ["cost", "common.charged"], ["request", "common.details"],
] as const;

type RequestRow = {
  id: string;
  startedAt: string;
  model: string;
  tone: RequestTone;
  status: MessageKey;
  reasoning?: RequestRecord["reasoning"];
  protocol?: string;
  tier?: string;
  speed?: number | null;
  keyName: string;
  keyHint: string;
  firstTokenMs: number | null;
  elapsedMs: number | null;
  tokens: number | bigint | null;
  charge: bigint | null;
  accounting: MessageKey;
  action: ReactNode;
};

export function RequestTable({ rows, extended = false }: { rows: readonly RequestRow[]; extended?: boolean }) {
  const { t, locale } = useLocale();
  const { formatDuration, formatSpeed, formatCompact, formatTime, formatUsd } = useFormatters();
  const date = useMemo(() => new Intl.DateTimeFormat(locale, { timeZone: "UTC", dateStyle: "short" }), [locale]);
  const clock = useMemo(() => new Intl.DateTimeFormat(locale, { timeZone: "UTC", timeStyle: "medium", hourCycle: "h23" }), [locale]);
  const visible = columns.filter(([, , extra]) => !extra || extended);
  return <table className="request-table" data-layout={extended ? undefined : "compact"}>
    <colgroup>{visible.map(([id]) => <col key={id} data-column={id} />)}</colgroup>
    <thead><tr>{visible.map(([id, title]) => <th key={id} scope="col" data-column={id}>
      {id === "request" ? <span className="sr-only">{t(title)}</span> : t(title)}
    </th>)}</tr></thead>
    <tbody>{rows.map(row => {
      const startedAt = new Date(row.startedAt);
      const reasoning = row.reasoning;
      const hasEffort = reasoning && [reasoning.requested, reasoning.effective]
        .some(effort => effort !== null && effort !== "reasoning.notRequested");
      return <tr key={row.id}>
        <td data-column="time" data-label={t("usage.timeUtc")}><time dateTime={row.startedAt} data-relay-tooltip={`${formatTime(row.startedAt)} UTC`}>
          <span>{date.format(startedAt)}</span>{" "}<span>{clock.format(startedAt)}</span></time></td>
        <td data-column="status"><RequestStatusIcon status={row.tone} label={t(row.status)} /></td>
        <td data-column="model"><code className="model-name">{row.model}</code></td>
        <td data-column="reasoning" data-label={hasEffort ? t("request.reasoning") : undefined}>
          {reasoning ? <ReasoningValue reasoning={reasoning} /> : "—"}</td>
        {extended && <><td data-column="protocol"><code>{row.protocol}</code></td><td data-column="tier">{row.tier}</td></>}
        <td data-column="key" data-label={t("common.apiKey")} data-relay-tooltip={row.keyHint} tabIndex={0}>{row.keyName}</td>
        <td data-column="timing" data-label={t("usage.firstTotal")}>{row.elapsedMs === null
          ? row.tone === "running" ? t("usage.inProgress") : "—"
          : `${formatDuration(row.firstTokenMs, 2)} / ${formatDuration(row.elapsedMs, 2)}`}</td>
        {extended && <td data-column="speed">{formatSpeed(row.speed ?? null)}</td>}
        <td data-column="tokens" data-label={t("common.tokens")}>{row.tokens === null
          ? <span aria-label={t("usage.tokenCountNotReceivedYet")}>—</span> : formatCompact(row.tokens)}</td>
        <td data-column="cost" data-label={t("common.charged")}>{row.charge === null
          ? <span className="pending-text">{t(row.accounting)}</span> : formatUsd(row.charge)}</td>
        <td data-column="request">{row.action}</td>
      </tr>;
    })}</tbody>
  </table>;
}
