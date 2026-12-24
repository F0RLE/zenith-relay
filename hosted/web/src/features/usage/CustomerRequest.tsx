import { useCallback, useState } from "react";
import type { CustomerDiagnostic } from "@/api/usage/requestDiagnostics";
import { readUsagePage, usageLink, type Hours, type UsageSelection } from "@/api/usage/usageReport";
import { CopyButton } from "@/components/CopyButton";
import { Search } from "@/components/Icons";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { RequestFailureNotice } from "@shared/usage/RequestStatus";
import { ReportStatus, retainReceipt, useReportRead } from "./ReportTools";
import { HostedRequestReceipt, RequestDetailsDialog } from "./RequestDetails";
import { receiptIssueTitle, receiptRecovery, type UsageReceipt } from "./receipt";

export const outcomes = { reserved: "status.held", dispatched: "status.running", completed: "status.completed",
  incomplete: "receipt.incomplete", failed: "status.error", uncertain: "receipt.uncertain" } as const;
export const outcomeIcons = { reserved: "running", dispatched: "running", completed: "completed",
  incomplete: "warning", failed: "failed", uncertain: "warning" } as const;

export function CustomerRequestRoute({ id, report, selection, hours, support, navigate }: {
  id: string; report: string | undefined; selection: UsageSelection; hours: Hours; support: string | undefined;
  navigate: (href: string) => void;
}) {
  const { t } = useLocale();
  const [retry, setRetry] = useState(0);
  const load = useCallback((signal: AbortSignal) => readUsagePage(report ? { report, ...selection } : undefined, undefined, id, signal),
    [id, report, selection, retry]);
  const { data: current, error, lastData } = useReportRead(load);
  const data = current ?? (!report && retainReceipt(error) && !lastData?.window && lastData?.items[0]?.id === id ? lastData : undefined);
  const receipt = data?.items[0];
  const refreshing = !!data && !current && !error;
  const refresh = () => { if (!refreshing) setRetry(n => n + 1); };
  const expired = error === "report_not_found" || error === "invalid_filter";
  const close = () => navigate(usageLink(report && !expired ? { ...selection, report } : {}, hours));
  return <RequestDetailsDialog onClose={close}>
    {data && error && <FailureNotice warning message={t("report.refreshFailed")} />}
    {!data ? <ReportStatus error={error} retry={expired ? close : refresh} />
      : !receipt ? <WorkspaceEmpty icon={Search} title={t("diagnostics.receiptNotFound")} />
      : <CustomerRequestReceipt receipt={receipt}
        live={!report && (data.diagnostic || receipt.charge === null || receipt.basis === "not_sent" || receipt.status !== "completed")
          ? { event: data.diagnostic, support, refresh, refreshing }
          : undefined} />}
  </RequestDetailsDialog>;
}

type LiveReceipt = { event: CustomerDiagnostic | null; support: string | undefined; refresh: () => void; refreshing: boolean };

export function CustomerRequestReceipt({ receipt: v, apiKey, live }: {
  receipt: UsageReceipt; apiKey?: { name: string; prefix: string } | undefined; live?: LiveReceipt | undefined;
}) {
  const errorCode = receiptIssueTitle(v) && live?.event?.code;
  return <HostedRequestReceipt receipt={v} tone={outcomeIcons[v.status]} status={outcomes[v.status]}
    keyName={apiKey?.name} keyHint={apiKey?.prefix} failure={errorCode ? { code: errorCode } : undefined}
    notice={live && <ReceiptDiagnostic receipt={v} live={live} />}
    technicalNotes={live && <ReceiptSupport receipt={v} event={live.event} support={live.support} />} />;
}

function ReceiptDiagnostic({ receipt, live: { event, refresh, refreshing } }: { receipt: UsageReceipt; live: LiveReceipt }) {
  const { t } = useLocale();
  const guidance = receiptRecovery(receipt);
  const check = <button type="button" className="button primary-button" aria-disabled={refreshing}
    onClick={() => { if (!refreshing) refresh(); }}>
    {t(refreshing ? "diagnostics.checkingStatus" : "diagnostics.checkStatus")}
  </button>;
  if (!guidance) return <div className="receipt-diagnostic">
    <p role="status">{t(receipt.status === "completed" ? "diagnostics.publicSettling" : "request.runningNotice")}</p>{check}
  </div>;
  const title = event && event.summary !== "diagnostics.publicUnavailable" ? event.summary : receiptIssueTitle(receipt);
  return <RequestFailureNotice className="receipt-diagnostic" titleId="request-issue" title={title && t(title)}
    warning={receipt.status !== "failed"} message={t(guidance)}>
    {receipt.basis !== "not_sent" && check}
  </RequestFailureNotice>;
}

function ReceiptSupport({ receipt, event, support }: Pick<LiveReceipt, "event" | "support"> & { receipt: UsageReceipt }) {
  const { t } = useLocale();
  const contact = receipt.charge !== null && receipt.basis !== "not_sent";
  const summary = JSON.stringify({
    api_version: 1, started_at: new Date(receipt.atMs).toISOString(), request_id: receipt.id,
    ...(event ? { diagnostic_version: event.version, code: event.code } : {}),
    coverage: event?.coverage ?? "unavailable", execution: receipt.status, accounting: receipt.accounting,
  }, null, 2);
  return <div className="receipt-actions">
    {receiptIssueTitle(receipt) && receipt.basis !== "not_sent" && (!event || event.summary === "diagnostics.publicUnavailable")
      && <small>{t("diagnostics.publicUnavailable")}</small>}
    <CopyButton label={t("diagnostics.copySupport")} text={summary} />
    {contact && support && <a className="entry-account-link" href={support} rel="noreferrer">{t("public.policy.support")}</a>}
    {contact && event?.action === "contact_support" && <small>{t("diagnostics.shareSummary")}</small>}
  </div>;
}
