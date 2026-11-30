import type { ReactNode } from "react";
import { Clock3, Download, KeyRound } from "../../components/Icons";
import { Dialog } from "../../components/Dialog";
import { executionLabels, generationSpeed, supportSummary } from "./model";
import type { RequestRecord } from "./model";
import { useLocale } from "../../i18n/LocaleProvider";
import { useFormatters } from "../../i18n/format";
import type { MessageKey } from "../../i18n/types";
import { RequestStatusIcon, type RequestTone } from "./RequestIndicators";
import { RequestTechnicalDetails } from "./RequestTechnicalDetails";
import { RequestTokens } from "./RequestTokens";
import "./request-details.css";

function downloadDiagnostics(record: RequestRecord, summary: string) {
  // Only the customer's request summary. No Desktop IPC, credentials or raw bodies.
  const url = URL.createObjectURL(new Blob([summary], { type: "text/plain;charset=utf-8" }));
  const link = document.createElement("a");
  link.href = url;
  link.download = `relay-request-${record.id.replace(/[^a-zA-Z0-9_-]/g, "_").slice(0, 100)}.txt`;
  link.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function RequestDetailsDialog({ onClose, children }: { onClose: () => void; children: ReactNode }) {
  const { t } = useLocale();
  return <Dialog title={t("request.requestDetails")} onClose={onClose} className="hosted-request-details">{children}</Dialog>;
}

export function RequestOverview({ model, tone, status, keyName, keyHint, startedAt, charge, firstTokenMs, elapsedMs, speed, action }: {
  model: string; tone: RequestTone; status: MessageKey; keyName: string; keyHint: string; startedAt: string;
  charge: bigint | null; firstTokenMs: number | null; elapsedMs: number | null; speed: number | null; action: ReactNode;
}) {
  const { t } = useLocale();
  const { formatDuration, formatUsd, formatSpeed, formatTime } = useFormatters();
  return <section className="request-overview" aria-label={t("request.requestResult")}>
    <div className="request-details-header">
      <div className="request-details-identity">
        <div className="request-details-model">
          <h3>{model}</h3>
          <RequestStatusIcon status={tone} label={t(status)} expanded />
        </div>
        <dl className="request-details-subtitle">
          <div><dt><KeyRound aria-hidden="true" /><span className="sr-only">{t("common.apiKey")}</span></dt><dd data-relay-tooltip={keyHint} tabIndex={0}>{keyName}</dd></div>
          <div><dt><Clock3 aria-hidden="true" /><span className="sr-only">{t("usage.timeUtc")}</span></dt><dd><time dateTime={startedAt}>{formatTime(startedAt)} UTC</time></dd></div>
        </dl>
      </div>
      {action}
    </div>
    <dl className="request-details-metrics">
      <div className="request-charge-metric"><dt>{t("common.charged")}</dt><dd data-testid="request-charge-total">{formatUsd(charge)}</dd></div>
      <div><dt>{t("request.firstOutput")}</dt><dd>{formatDuration(firstTokenMs)}</dd></div>
      <div><dt>{t("request.responseTime")}</dt><dd>{formatDuration(elapsedMs)}</dd></div>
      <div><dt>{t("usage.generationSpeed")}</dt><dd>{formatSpeed(speed)}</dd></div>
    </dl>
  </section>;
}

export function RequestDetails({ record, onClose }: { record: RequestRecord; onClose: () => void }) {
  const { t, localize, locale } = useLocale();
  return <RequestDetailsDialog onClose={onClose}>
    <RequestOverview model={record.model.name} tone={record.execution} status={executionLabels[record.execution]}
      keyName={record.key.name} keyHint={record.key.mask} startedAt={record.startedAt} charge={record.billing.postedMicroUsd}
      firstTokenMs={record.timing.firstTokenMs} elapsedMs={record.timing.totalMs} speed={generationSpeed(record)}
      action={<button type="button" className="button request-details-export" aria-label={t("request.downloadRequestDiagnostics")} data-relay-tooltip={t("request.downloadRequestDetails")} onClick={() => downloadDiagnostics(record, supportSummary(record, locale))}>
        <Download aria-hidden="true" />
      </button>} />
    {record.execution === "failed" && <section className="request-notice" data-status="failed"><h3>{localize(record.response.result)}</h3>{record.response.guidance && <p>{localize(record.response.guidance)}</p>}</section>}
    {record.execution === "running" && <section className="request-notice"><h3>{t("request.requestInProgress")}</h3><p>{t("request.runningNotice")}</p></section>}
    {record.execution === "completed" && record.accounting === "pending" && <section className="request-notice"><h3>{t("request.responseCompleteAccountingPending")}</h3><p>{t("request.pendingNotice")}</p></section>}
    <RequestTokens record={record} />
    <RequestTechnicalDetails record={record} />
  </RequestDetailsDialog>;
}
