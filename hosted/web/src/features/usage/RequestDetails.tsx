import type { ReactNode } from "react";
import { RequestMetric, RequestReceipt } from "@shared/usage/RequestReceipt";
import { RequestFailureNotice } from "@shared/usage/RequestStatus";
import { reportKeyPrefix } from "@/api/usage/usageReport";
import { KeyRound } from "@/components/Icons";
import { Dialog } from "@/components/Dialog";
import { useLocale } from "@/i18n/LocaleProvider";
import { useFormatters } from "@/i18n/format";
import type { MessageKey } from "@/i18n/types";
import { RequestStatusIcon, type RequestTone } from "./RequestIndicators";
import { netCharge, receiptIssueTitle, receiptRecovery, type UsageReceipt } from "./receipt";
import { RequestTechnicalDetails, type OwnerDetails, type RequestFailure } from "./RequestTechnicalDetails";
import { RequestTokens } from "./RequestTokens";
import "./request-details.css";

export function RequestDetailsDialog({ onClose, children, action }: { onClose: () => void; children: ReactNode; action?: ReactNode }) {
  const { t } = useLocale();
  return <Dialog title={t("request.requestDetails")} onClose={onClose} headerActions={action} className="hosted-request-details">{children}</Dialog>;
}

export function HostedRequestReceipt({ receipt, tone, status, keyName, keyHint, notice, owner, failure, technicalNotes }: {
  receipt: UsageReceipt; tone: RequestTone; status: MessageKey;
  keyName?: string | null | undefined; keyHint?: string | undefined;
  notice?: ReactNode;
  technicalNotes?: ReactNode;
  owner?: OwnerDetails;
  failure?: RequestFailure | undefined;
}) {
  const { t } = useLocale();
  const { formatDuration, formatUsd, formatSpeed, formatTime } = useFormatters();
  const startedAt = new Date(receipt.atMs).toISOString();
  const hint = keyHint ?? reportKeyPrefix(receipt.keyId);
  const firstToken = owner ? owner.firstToken : receipt.firstToken;
  const { elapsed, generation, image } = receipt;
  const pending = receipt.charge === null && (receipt.status === "completed" ? "request.pendingNotice"
    : receipt.accounting === "held" ? "request.runningNotice" : "report.awaitingAccounting");
  const recovery = receiptRecovery(receipt);
  const issue = receiptIssueTitle(receipt);
  const badge = <RequestStatusIcon status={tone} label={t(status)} expanded />;
  return <RequestReceipt model={receipt.model} status={receipt.status === "failed" || receipt.status === "incomplete"
    ? <span className="sr-only">{badge}</span> : badge}
    amount={receipt.charge === null
      ? { kind: "hold", label: t("receipt.hold"), value: formatUsd(receipt.hold) }
      : { kind: "charge", label: t("common.charged"), value: formatUsd(netCharge(receipt)) }}
    notice={notice ?? (recovery ? <RequestFailureNotice className="request-notice" warning={receipt.status !== "failed"}
      title={issue && t(issue)}
      message={t(recovery)} /> : pending && <p role="status">{t(pending)}</p>)}
    source={{ icon: <KeyRound aria-hidden />, label: t("common.apiKey"), value: keyName ?? hint, ...(keyName && { hint }) }}
    started={{ label: t("usage.timeUtc"), iso: startedAt,
      value: t("format.utc", { time: formatTime(startedAt) }) }}
    metricsLabel={t("request.requestResult")}
    metrics={<>
      {elapsed != null && <RequestMetric label={t("request.responseTime")} value={formatDuration(elapsed)} />}
      {!image && firstToken != null && <RequestMetric label={t("request.firstOutput")} value={formatDuration(firstToken)} />}
      {!image && generation != null && <RequestMetric label={t("usage.generationSpeed")} value={formatSpeed(generation)} />}
    </>}
    usage={<RequestTokens receipt={receipt} cacheWrite={owner ? owner.cacheWrite : receipt.cacheWrite} />}
    technical={<RequestTechnicalDetails receipt={receipt} owner={owner} failure={failure}>{technicalNotes}</RequestTechnicalDetails>} />;
}
