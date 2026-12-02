import { useCallback, useState } from "react";
import { textProtocolLabels } from "../../api/catalog";
import { defaultOwnerUsage, ownerLoginHref, ownerRequestPath, ownerUsageHref, parseOwnerUsageView, type OwnerUsageView } from "../../api/ownerUsage";
import { customerCasePath } from "../../api/customerAccess";
import { diagnosticOrigins, diagnosticSeverities, diagnosticStages, type OwnerDiagnostic } from "../../api/requestDiagnostics";
import { CopyButton } from "../../components/CopyButton";
import { RefreshCw } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import { useFormatters } from "../../i18n/format";
import { reportKeyPrefix } from "../../api/usageReport";
import { ReportStatus, retainReceipt, useReportRead } from "../usage/ReportTools";
import { RequestDetailsDialog, RequestOverview } from "../usage/RequestDetails";
import { RequestTechnicalDisclosure } from "../usage/RequestTechnicalDetails";
import { RequestTokenLedger } from "../usage/RequestTokens";
import type { OwnerReportReads } from "./OwnerReports";
import { accountingLabel, executionLabel, issueLabel, requestOutcome, usd, utcStamp } from "./ownerUsageDisplay";

const settlementBasis = { provider_final: "receipt.final", provider_partial: "receipt.partial",
  not_sent: "receipt.notSent", policy_waiver: "receipt.waived" } as const;
const eventLabel = { reserved: "ownerUsage.reservation", dispatch_permitted: "ownerUsage.permit",
  terminal_observed: "ownerUsage.terminal", terminal_applied: "ownerUsage.terminalApplied", hold_closed: "ownerUsage.holdClosed",
  late_usage: "ownerUsage.lateUsage", credit_posted: "ownerUsage.creditPosted" } as const;

type RequestData = Awaited<ReturnType<OwnerReportReads["request"]>>;

export function OwnerRequest({ url, load, customerCases, onClose }: {
  url: URL; load: OwnerReportReads["request"]; customerCases: boolean; onClose: () => void;
}) {
  const { t } = useLocale();
  const id = ownerRequestPath(url.pathname);
  const [seq, setSeq] = useState(0);
  const read = useCallback((signal: AbortSignal) => load(id!, signal), [id, load, seq]);
  const { data: current, error, lastData } = useReportRead(id ? read : null, ownerLoginHref(url));
  const data = current ?? (retainReceipt(error) && lastData?.receipt.id === id ? lastData : undefined);
  const refresh = () => setSeq(n => n + 1);
  const blocked = !current && !error;
  const receipt = data?.receipt;
  const prefix = receipt ? reportKeyPrefix(receipt.keyId) : "";
  return <RequestDetailsDialog onClose={onClose}>
    {data && error && <p className="receipt-refresh-error" role="alert">{t("report.refreshFailed")}</p>}
    {!id || error === "not_found" ? <p role="status">{t("ownerUsage.missing")}</p>
      : !data || !receipt ? <ReportStatus error={error} retry={refresh} />
      : <>
        <RequestOverview model={receipt.model} {...requestOutcome(receipt.status)}
          keyName={data.keyName ?? prefix} keyHint={prefix} startedAt={new Date(receipt.atMs).toISOString()}
          charge={receipt.charge === null ? null : receipt.charge - (receipt.credit?.amount ?? 0n)}
          firstTokenMs={data.firstToken} elapsedMs={receipt.elapsed} speed={receipt.generation}
          action={<button type="button" className="button request-details-export report-refresh" aria-label={t("ownerUsage.refreshRequest")}
            data-relay-tooltip={t("ownerUsage.refreshRequest")} aria-disabled={blocked}
            onClick={() => { if (!blocked) refresh(); }}><RefreshCw aria-hidden="true" /></button>} />
        <CaseNotice data={data} />
        <CaseUsage data={data} />
        <CaseTechnical data={data} view={parseOwnerUsageView(url.search) ?? defaultOwnerUsage} customerCases={customerCases} />
      </>}
  </RequestDetailsDialog>;
}

function CaseNotice({ data }: { data: RequestData }) {
  const { t } = useLocale();
  const attention = data.attention.filter(x => x === "usage_evidence" || x === "credit_pending");
  const failed = data.attention.includes("execution");
  const diagnostic = data.diagnostics.find(event => event.severity === "critical")
    ?? data.diagnostics.find(event => event.severity === "error") ?? data.diagnostics.at(-1);
  if (failed || attention.length) return <section className="request-notice" data-status={data.receipt.status === "failed" ? "failed" : undefined}>
    <h3>{t(failed ? diagnostic?.summary ?? "ownerUsage.causeUnknown" : issueLabel[attention[0]!])}</h3>
    {attention.slice(failed ? 0 : 1).map(issue => <p key={issue}>{t(issueLabel[issue])}</p>)}
  </section>;
  if (data.receipt.status === "reserved" || data.receipt.status === "dispatched")
    return <section className="request-notice"><h3>{t("request.requestInProgress")}</h3><p>{t("request.runningNotice")}</p></section>;
  return data.attention.includes("settlement") ? <section className="request-notice">
    <h3>{t("request.responseCompleteAccountingPending")}</h3><p>{t("request.pendingNotice")}</p>
  </section> : null;
}

function CaseUsage({ data }: { data: RequestData }) {
  const { t } = useLocale();
  const { formatInteger } = useFormatters();
  const { input, output, cached, total, image } = data.receipt;
  return image ? <section className="request-token-details" aria-label={t("receipt.generatedImages")}>
    <dl className="request-token-total"><div><dt>{t("receipt.generatedImages")}</dt><dd>{formatInteger(image.count)}</dd></div></dl>
  </section> : <RequestTokenLedger counts={{ total, inputTotal: input, output, cacheRead: cached, cacheWrite: data.cacheWrite,
    input: input !== null && cached !== null && data.cacheWrite !== null ? input - cached - data.cacheWrite : null,
    reasoning: null, visible: null }} />;
}

function CaseTechnical({ data, view, customerCases }: { data: RequestData; view: OwnerUsageView; customerCases: boolean }) {
  const { t, locale } = useLocale();
  const { id, keyId, model, tariff, hold, status, accounting, charge, credit, basis, quality } = data.receipt;
  const cost = data.attempt?.value;
  const margin = basis === "provider_final" && charge !== null && cost != null ? charge - (credit?.amount ?? 0n) - cost : null;
  return <RequestTechnicalDisclosure>
    <dl className="request-technical-grid">
      <div className="request-id"><dt>{t("request.requestId")}</dt><dd><code>{id}</code>
        <CopyButton text={id} label={t("request.copyRequestId")} compact /></dd></div>
      <div><dt>{t("common.model")}</dt><dd><code>{model}</code></dd></div>
      <div><dt>{t("ownerUsage.workspaceId")}</dt><dd>{customerCases ? <a className="entry-account-link" href={customerCasePath(data.workspace)}
        aria-label={t("access.openCase", { id: data.workspace })}><code>{data.workspace}</code></a> : <code>{data.workspace}</code>}</dd></div>
      <div><dt>{t("ownerUsage.keyId")}</dt><dd><a className="entry-account-link"
        href={ownerUsageHref({ ...view, key: keyId })}><code>{keyId}</code></a></dd></div>
      <div><dt>{t("usage.protocolFormat")}</dt><dd>{textProtocolLabels[data.protocol]} · {data.streaming ? t("usage.streamingFormat") : "JSON"}</dd></div>
      <div><dt>{t("receipt.tariffRevision")}</dt><dd>{tariff.toLocaleString(locale)}</dd></div>
      <div><dt>{t("usage.execution")}</dt><dd>{t(executionLabel[status])}</dd></div>
      <div><dt>{t("usage.accounting")}</dt><dd>{t(accountingLabel[accounting])}{basis && ` · ${t(settlementBasis[basis])}`}</dd></div>
      <div><dt>{t("ownerUsage.initialHold")}</dt><dd>{usd(hold, locale)}</dd></div>
      {margin !== null && <div><dt>{t("ownerUsage.marginEstimate")}</dt><dd>{usd(margin, locale)}</dd></div>}
      {credit && <><div><dt>{t("ownerUsage.originalCharge")}</dt><dd>{usd(charge, locale)}</dd></div>
        <div><dt>{t("receipt.credit")}</dt><dd>{usd(credit.amount, locale)}</dd></div></>}
    </dl>
    {((quality === "final" && basis !== "provider_final") || (quality === "partial" && !basis)) &&
      <p className="owner-case-note">{t(quality === "final" ? "receipt.final" : "receipt.partial")}</p>}
    {(data.diagnostics.length > 0 || data.attention.includes("execution")) && <DiagnosticObservations events={data.diagnostics} />}
    <RequestTimeline data={data} view={view} />
    <time className="owner-case-updated" dateTime={new Date(data.asOf).toISOString()}>{t("report.asOf", { time: utcStamp(data.asOf, locale) })}</time>
  </RequestTechnicalDisclosure>;
}

function RequestTimeline({ data, view }: { data: RequestData; view: OwnerUsageView }) {
  const { t, locale } = useLocale();
  const { attempt } = data;
  return <section className="owner-request-timeline" aria-labelledby="owner-timeline">
    <h3 id="owner-timeline">{t("ownerUsage.timeline")}</h3>
    <ol className="owner-timeline">
      {data.timeline.map(({ event, at }) => <li key={event}>
        <div className="owner-timeline-point"><span>{t(eventLabel[event])}</span>
          <time dateTime={new Date(at).toISOString()}>{utcStamp(at, locale, true)}</time></div>
        {event === "dispatch_permitted" && attempt && <dl className="owner-attempt">
          <dt>{t("ownerUsage.attemptId")}</dt><dd><code>{attempt.id}</code></dd>
          <dt>{t("ownerUsage.sourceId")}</dt><dd>{attempt.source
            ? <a className="entry-account-link" href={ownerUsageHref({ ...view, source: attempt.source })}><code>{attempt.source}</code></a> : "—"}</dd>
          {attempt.revision !== null && <><dt>{t("ownerUsage.purchaseRevision")}</dt><dd>{attempt.revision.toLocaleString(locale)}</dd></>}
          <dt>{t("ownerUsage.supplierValue")}</dt><dd>{usd(attempt.value, locale)}</dd>
          {attempt.backup && <><dt>{t("ownerUsage.backup")}</dt>
            <dd><details>
              <summary>{t("ownerUsage.backupVersion", { revision: attempt.backup.revision.toLocaleString(locale) })}</summary>
              <ul aria-label={t("ownerUsage.quotaEvidence")}>
                {attempt.backup.observations.map(id => <li key={id}><code>{id}</code></li>)}
              </ul>
            </details></dd></>}
          {attempt.terminal && <><dt>{t("ownerUsage.terminalState")}</dt><dd>{t(executionLabel[attempt.terminal])}</dd></>}
        </dl>}
      </li>)}
    </ol>
    {attempt && <p className="owner-case-note">{t("ownerUsage.deliveryUnknown")}</p>}
  </section>;
}

function DiagnosticObservations({ events }: { events: OwnerDiagnostic[] }) {
  const { t, locale } = useLocale();
  return <section className="owner-diagnostics" aria-labelledby="owner-diagnostic-heading">
    <div className="owner-diagnostics-heading">
      <h3 id="owner-diagnostic-heading">{t("diagnostics.title")}</h3>
      <span>{t(events.length ? "diagnostics.partialCoverage" : "ownerUsage.causeUnknown")}</span>
    </div>
    {events.length > 0 && <ul className="owner-timeline">
      {events.map(event => <li key={event.id}>
        <div className="owner-timeline-point">
          <strong>{t(event.summary)}</strong>
          <time dateTime={new Date(event.happened ?? event.observed).toISOString()} data-relay-tooltip={utcStamp(event.observed, locale, true)}>
            {event.happened === null && <>{t("diagnostics.recorded")} </>}{utcStamp(event.happened ?? event.observed, locale, true)}
          </time>
        </div>
        <div className="owner-diagnostic-meta">
          <span>{t(diagnosticStages[event.stage])}</span>
          <span data-severity={event.severity}>{t(diagnosticSeverities[event.severity])}</span>
          {event.origin && <span>{t(diagnosticOrigins[event.origin])}</span>}
          <code>{event.code}</code>
          {event.status !== null && <span>HTTP {event.status}</span>}
          {event.causeUnknown && <span>{t("ownerUsage.causeUnknown")}</span>}
        </div>
      </li>)}
    </ul>}
  </section>;
}
