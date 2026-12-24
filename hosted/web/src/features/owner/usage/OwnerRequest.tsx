import { useCallback, useState } from "react";
import { textProtocolLabels } from "@/api/models/catalog";
import { ownerLoginHref } from "@/api/owner/ownerNavigation";
import { ownerRequestPath } from "@/api/owner/ownerUsage";
import { RefreshCw } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { RequestFailureNotice } from "@shared/usage/RequestStatus";
import { ReportStatus, retainReceipt, useReportRead } from "@/features/usage/ReportTools";
import { HostedRequestReceipt, RequestDetailsDialog } from "@/features/usage/RequestDetails";
import { receiptIssueTitle, receiptRecovery } from "@/features/usage/receipt";
import type { OwnerReportReads } from "./OwnerReports";
import { issueLabel, requestOutcome } from "./ownerUsageDisplay";

type RequestData = Awaited<ReturnType<OwnerReportReads["request"]>>;

export function OwnerRequest({ url, load, onClose }: {
  url: URL; load: OwnerReportReads["request"]; onClose: () => void;
}) {
  const { t } = useLocale();
  const id = ownerRequestPath(url.pathname);
  const [seq, setSeq] = useState(0);
  const read = useCallback((signal: AbortSignal) => load(id!, signal), [id, load, seq]);
  const { data: current, error, lastData } = useReportRead(id ? read : null, ownerLoginHref(url));
  const data = current ?? (retainReceipt(error) && lastData?.receipt.id === id ? lastData : undefined);
  const refresh = () => setSeq(n => n + 1);
  const blocked = !current && !error;
  const canRefresh = data && (data.attention.some(issue => issue !== "execution")
    || (data.receipt.basis !== "not_sent" && (data.receipt.status !== "completed" || data.receipt.charge === null)));
  return <RequestDetailsDialog onClose={onClose} action={canRefresh &&
    <button type="button" className="icon-button report-refresh" aria-label={t("ownerUsage.refreshRequest")}
      data-relay-tooltip={t("ownerUsage.refreshRequest")} aria-disabled={blocked}
      onClick={() => { if (!blocked) refresh(); }}><RefreshCw aria-hidden="true" /></button>}>
    {data && error && <FailureNotice warning message={t("report.refreshFailed")} />}
    {!id || error === "not_found" ? <p role="status">{t("ownerUsage.missing")}</p>
      : !data ? <ReportStatus error={error} retry={refresh} />
      : <CaseReceipt key={id} data={data} />}
  </RequestDetailsDialog>;
}

function CaseReceipt({ data }: { data: RequestData }) {
  const { t } = useLocale();
  const { receipt, diagnostics, attention } = data;
  const failed = attention.includes("execution");
  const mainEvent = failed ? diagnostics.find(event => event.severity === "critical")
    ?? diagnostics.find(event => event.severity === "error") ?? diagnostics.at(-1) : undefined;
  const guidance = receiptRecovery(receipt);
  const summary = mainEvent?.summary === "diagnostics.unclassified" ? undefined : mainEvent?.summary;
  const outcome = receiptIssueTitle(receipt);
  const notSent = receipt.basis === "not_sent";
  const title = notSent ? outcome : summary ?? outcome;
  const [issue, ...warnings] = [
    ...(title ? [title] : []),
    ...(guidance ? [guidance] : []),
    ...attention.filter(x => x === "credit_pending" || (x === "usage_evidence" && receipt.quality !== "partial"))
      .map(x => issueLabel[x]),
  ];
  return <HostedRequestReceipt receipt={receipt} {...requestOutcome(receipt.status)} keyName={data.keyName}
    notice={issue && <RequestFailureNotice className="request-notice" titleId="request-issue" title={t(issue)}
      warning={receipt.status !== "failed"} message={warnings.map(key => <p key={key}>{t(key)}</p>)} />}
    technicalNotes={<>
      {notSent && summary && <small>{t(summary)}</small>}
      {failed && (!mainEvent || mainEvent.causeUnknown) && <small>{t(issueLabel.execution)}</small>}
    </>}
    failure={mainEvent && { code: mainEvent.code, status: mainEvent.status }}
    owner={{
      firstToken: data.firstToken, cacheWrite: data.cacheWrite, protocol: textProtocolLabels[data.protocol], streaming: data.streaming,
      diagnostic: mainEvent && { stage: mainEvent.stage, category: mainEvent.category, origin: mainEvent.origin },
    }} />;
}
