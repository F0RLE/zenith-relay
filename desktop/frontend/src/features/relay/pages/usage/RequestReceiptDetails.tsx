import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { RequestDisclosure, RequestField, RequestFields } from "@shared/usage/RequestReceipt";
import { CopyButton } from "@/features/relay/components/Ui";
import { formatFullNumber } from "@/features/relay/usageTotals";
import { durationLabel, requestCacheStorage } from "./requestCacheStorage";
import { hasRequestParameters, RequestParameters } from "./RequestParameters";
import type { UsageRow } from "./usageData";
import { differentAppliedTier, formatErrorOrigin, formatTransport, isTransportDiagnostic, prefixErrorOrigin, requestStatusKind } from "./usageReportFormat";

function connectionChoice(routing: UsageRow["routing"]) {
  if (!routing) return null;
  if (routing.reason === "response_affinity") return "responseOwner";
  const reason = routing.reason;
  const selection = reason === "resource_pace" || reason === "stability" || reason === "purchase_cost"
    || reason === "parallel_load" || reason === "quota_headroom" || reason === "subscription_expiry"
    || reason === "manual_priority" || reason === "fair_rotation" || reason === "provider_credits" ? reason : null;
  if (routing.cacheContext?.baseline === "completed_request" && routing.cacheContext.candidateChanged === true) {
    if (routing.cacheAffinity?.reason === "owner_unavailable") {
      if (routing.cacheAffinity.ownerBlockReason === "rate_limited") return "rateLimit";
      if (routing.cacheAffinity.ownerBlockReason === "account_quota_limit") return "quotaLimit";
      if (routing.cacheAffinity.ownerBlockReason === "quota_exhausted" || routing.cacheAffinity.ownerBlockReason === "linked_quota_exhausted") return "quota";
    }
    return selection ?? "changed";
  }
  if (routing.cacheAffinity?.selection === "warm_alternative") return "usedBefore";
  if (routing.reason === "prompt_cache_affinity" || routing.cacheAffinity?.selection === "preferred") return "chatOwner";
  return selection;
}

type Field = { key: string; label: string; value: string; copy?: string | undefined };
type Group = "identifiers" | "route" | "cache" | "error";

export function RequestReceiptDetails({ row, children }: { row: UsageRow; children?: ReactNode }) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage ?? i18n.language;
  const groups: Record<Group, Field[]> = { identifiers: [], route: [], cache: [], error: [] };
  const add = (group: Group, label: string, value: string | null | undefined, copy?: string) => {
    if (value) groups[group].push({ key: label, label: t(label), value, copy });
  };
  add("identifiers", "usage.localRequestId", row.requestId, "usage.copyRequestId");
  if (row.upstreamError?.requestId !== row.requestId) {
    add("identifiers", "usage.upstreamRequestId", row.upstreamError?.requestId, "usage.copyUpstreamRequestId");
  }

  const choice = connectionChoice(row.routing);
  if (choice) add("route", "usage.connectionChoice", t(`usage.connectionChoices.${choice}`));
  const upstream = row.routing?.transport?.upstream;
  if (upstream && upstream !== row.transport) add("route", "usage.providerTransport", formatTransport(upstream, t));
  add("route", "usage.upstreamTier", differentAppliedTier(row, t));

  const { requestedModel, routedModel } = row;
  const declaredModel = row.routing?.upstreamResponseModel;
  if (requestedModel !== row.model) add("route", "usage.requestedModel", requestedModel, "usage.copyModelId");
  if (routedModel !== row.model && routedModel !== requestedModel) add("route", "usage.routedModel", routedModel);
  if (declaredModel !== row.model && declaredModel !== routedModel) add("route", "usage.upstreamResponseModel", declaredModel);

  const { mode, retention, reported, writes } = requestCacheStorage(row.toolUse?.providerUsage, row.cacheWriteTtl);
  if (mode) add("cache", "usage.cacheReport.mode", t(`usage.cacheReport.${mode}`));
  if (retention === "in_memory") add("cache", "usage.cacheReport.storage", t("usage.cacheReport.inMemory"));
  else if (retention) add("cache", "usage.cacheReport.defaultRetention", durationLabel(retention, locale));
  if (reported.length) add("cache", "usage.cacheReport.retention", reported.map((window) => durationLabel(window, locale)).join(" / "));
  for (const { key, window, count } of writes) {
    groups.cache.push({ key: `write:${key}`, label: t("usage.cacheReport.writtenFor", { duration: durationLabel(window, locale) }),
      value: t("usage.cacheReport.tokens", { value: formatFullNumber(count, locale) }) });
  }

  let providerMessage: string | undefined;
  if (requestStatusKind(row) === "error") {
    if (row.errorOrigin) add("error", "usage.errorOrigin", formatErrorOrigin(row.errorOrigin, t));
    const error = row.upstreamError;
    if (row.httpStatus != null) add("error", "usage.httpStatus", String(row.httpStatus));
    add("error", "usage.errorCategory", row.errorCategory);
    add("error", "usage.errorParameter", error?.parameter);
    if (error?.httpStatus != null && error.httpStatus !== row.httpStatus) add("error", "usage.upstreamHttpStatus", String(error.httpStatus));
    if (isTransportDiagnostic(error)) {
      add("error", "usage.socketEvent", error?.websocketStreamFailure);
      add("error", "usage.socketDetail", error?.websocketStreamDetail);
      add("error", "usage.transportDiagnostic", error?.message);
    } else {
      const message = error?.message?.trim();
      if (message) providerMessage = prefixErrorOrigin(row.errorOrigin, message);
      if (error?.code !== row.errorCategory) add("error", "usage.upstreamErrorCode", error?.code);
      if (error?.errorType !== error?.code) add("error", "usage.upstreamErrorType", error?.errorType);
    }
  }
  if (!providerMessage && !Object.values(groups).some(group => group.length) && !hasRequestParameters(row)) return null;
  const render = (group: Group, title = "") => groups[group].length > 0 &&
    <RequestFields title={title} className={group === "identifiers" ? "request-id-list" : `request-${group}-fields`}>
      {groups[group].map(({ key, label, value, copy }) =>
        <RequestField key={key} label={label} copy={copy && <CopyButton value={value} label={t(copy)} />}>{value}</RequestField>)}
    </RequestFields>;
  return <RequestDisclosure title={t("usage.receiptDetails")}>
    {render("identifiers")}
    {render("error", t("usage.requestSections.error"))}
    {groups.error.length > 0 && row.upstreamError?.websocketStreamFailure === "close_before_terminal"
      && row.upstreamError.websocketStreamDetail === "close_restart" && <p className="form-note">{t("usage.recovery.restart")}</p>}
    {providerMessage && <div className="request-provider-response">
      <h4>{t("feedback.fields.message")}</h4>
      <div className="request-upstream-message">
        <span dir="auto">{providerMessage}</span>
        <CopyButton value={providerMessage} label={t("usage.copyUpstreamError")} />
      </div>
      {row.upstreamError?.truncated && <p className="form-note">{t("usage.upstreamErrorTruncated")}</p>}
    </div>}
    <RequestParameters row={row} />
    {render("route", t("usage.requestSections.route"))}
    {render("cache", t("usage.requestSections.cache"))}
    {children}
  </RequestDisclosure>;
}
