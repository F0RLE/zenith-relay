import type { ReactNode } from "react";
import { RequestDisclosure, RequestField, RequestFields } from "@shared/usage/RequestReceipt";
import { diagnosticCategories, diagnosticOrigins, diagnosticStages, type readOwnerDiagnostic } from "@/api/usage/requestDiagnostics";
import { usageTransports } from "@/api/usage/usageReport";
import { CopyButton } from "@/components/CopyButton";
import { useFormatters } from "@/i18n/format";
import { useLocale } from "@/i18n/LocaleProvider";
import { usageProtocolKey } from "./model";
import type { UsageReceipt } from "./receipt";

export type OwnerDetails = {
  diagnostic?: Pick<ReturnType<typeof readOwnerDiagnostic>, "stage" | "category" | "origin"> | undefined;
  firstToken: number | null;
  cacheWrite: bigint | null;
  protocol: string;
  streaming: boolean;
};

export type RequestFailure = { code: string; status?: number | null };

export function RequestTechnicalDetails({ receipt, owner, failure, children }: {
  receipt: UsageReceipt; owner: OwnerDetails | undefined; failure: RequestFailure | undefined;
  children?: ReactNode;
}) {
  const { t } = useLocale();
  const { formatUsd } = useFormatters();
  const { id, credit, charge, transport } = receipt;
  const diagnostic = owner?.diagnostic;
  const protocol = owner?.protocol ?? (receipt.protocol && t(usageProtocolKey(receipt.protocol)));
  return <RequestDisclosure title={t("request.technicalDetails")}>
    <RequestFields className="request-id-list">
      <RequestField label={t("request.requestId")} copy={<CopyButton text={id} label={t("request.copyRequestId")} compact />}>{id}</RequestField>
    </RequestFields>
    {(protocol || transport) && <RequestFields title={t("request.parameters")} className="request-details-parameters">
      {protocol && <RequestField label={t("common.protocol")}>{protocol}</RequestField>}
      {transport && <RequestField label={t("usage.transport")}>{usageTransports[transport]}</RequestField>}
      {owner && <RequestField label={t("request.responseMode")}>{t(owner.streaming ? "usage.streamingFormat" : "usage.jsonFormat")}</RequestField>}
    </RequestFields>}
    {failure && <RequestFields title={t("diagnostics.title")} className="request-diagnostics">
      <RequestField label={t("request.errorCode")}><code aria-describedby="request-issue">{failure.code}</code></RequestField>
      {failure.status != null && <RequestField label={t("common.status")}>{t("format.httpStatus", { status: failure.status })}</RequestField>}
      {diagnostic && diagnostic.stage !== "unknown" &&
        <RequestField label={t("diagnostics.stage")}>{t(diagnosticStages[diagnostic.stage])}</RequestField>}
      {diagnostic && diagnostic.category !== "unknown" && diagnosticCategories[diagnostic.category] !== diagnosticStages[diagnostic.stage] &&
        <RequestField label={t("diagnostics.category")}>{t(diagnosticCategories[diagnostic.category])}</RequestField>}
      {diagnostic?.origin && <RequestField label={t("diagnostics.origin")}>{t(diagnosticOrigins[diagnostic.origin])}</RequestField>}
    </RequestFields>}
    {credit && <RequestFields title={t("receipt.credit")} className="request-accounting">
      <RequestField label={t("ownerUsage.originalCharge")}>{formatUsd(charge)}</RequestField>
      <RequestField label={t("billing.refunded")}>+{formatUsd(credit.amount)}</RequestField>
    </RequestFields>}
    {(receipt.status === "incomplete" || receipt.basis === "provider_partial") && <small>{t("diagnostics.toolActions")}</small>}
    {children}
  </RequestDisclosure>;
}
