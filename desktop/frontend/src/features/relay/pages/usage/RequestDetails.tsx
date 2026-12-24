import { Download, Link } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { relayCommands } from "@/features/relay/api/commands";
import { Button, Dialog } from "@/features/relay/components/Ui";
import { RequestFailureNotice } from "@shared/usage/RequestStatus";
import { formatNumber } from "@shared/formatting/numberFormatting";
import { RequestMetric, RequestReceipt } from "@shared/usage/RequestReceipt";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { formatUsageApiEquivalent } from "@/features/relay/usageFormatting";
import { requestSpeed } from "@/features/relay/usageSpeed";
import { formatFullNumber, measuredCacheHitRate } from "@/features/relay/usageTotals";
import { RequestReceiptDetails } from "./RequestReceiptDetails";
import { RequestTokenLedger } from "./RequestTokenLedger";
import type { UsageRow } from "./usageData";
import { formatDurationMs, missingRequiredToolCall, requestFailureTitle, requestRecoveryKey, requestStatusKind, requestStatusLabel } from "./usageReportFormat";
import { requestIndicator, SpeedValue } from "./usageReportParts";

export function RequestDetails({ row, local, onClose }: {
  row: UsageRow; local: boolean; onClose: () => void;
}) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage ?? i18n.language;
  const { perform, busy } = useRelayState();
  const { status, hint, icon } = requestIndicator(row, t);
  const timestamp = Date.parse(row.time);
  const speed = requestSpeed(row);
  const cacheShare = measuredCacheHitRate(row.inputTokens, row.cachedInputTokens);
  const price = row.apiEquivalent;
  const label = requestStatusLabel(row, t);
  const badge = <span className="request-details-status" data-status={status} role="img" aria-label={hint}
    data-relay-tooltip={hint !== label ? hint : undefined}>{icon}{label}</span>;
  return <Dialog title={t("usage.requestDetails")} onClose={onClose} className="request-details-dialog"
    backdropClassName="request-details-backdrop" restoreFocus="after-paint">
    <RequestReceipt model={row.model ?? t("common.unknown")}
      status={status === "error" ? <span className="sr-only">{badge}</span> : badge}
      amount={price && (price.microUsd > 0 || price.pricedTokens > 0) ? {
        kind: "estimate", label: t("usage.apiEquivalent"),
        value: <span className="request-details-cost-value" data-relay-tooltip={t("usage.requestApiEquivalentHint", { count: price.unpricedTokens })}>
          {formatUsageApiEquivalent(price, locale, 6)}</span>,
      } : undefined}
      source={{ icon: <Link />, label: t("usage.requestConnection"), value: row.connection }}
      started={Number.isFinite(timestamp) ? { label: t("usage.time"), iso: row.time,
        value: new Intl.DateTimeFormat(locale, { dateStyle: "short", timeStyle: "medium" }).format(timestamp) } : undefined}
      notice={status === "error" || status === "cancelled" ? <RequestFailure row={row} /> : row.success && missingRequiredToolCall(row.toolUse)
        ? <RequestFailureNotice warning message={t("usage.toolCallMissing")} /> : null}
      metricsLabel={t("usage.requestSections.metrics")}
      metrics={<>
        {row.duration != null && <RequestMetric label={t("usage.responseTime")} value={formatDurationMs(row.duration, locale, t)} />}
        {row.ttft != null && !row.imageUsage && <RequestMetric label={t("usage.firstResponse")} value={formatDurationMs(row.ttft, locale, t)} />}
        {speed != null && <RequestMetric label={t("usage.averageSpeed")} value={<SpeedValue value={speed} />} />}
        {row.textOutputSpeed != null && <RequestMetric label={t("usage.outputSpeed")} value={<SpeedValue value={row.textOutputSpeed} estimate />} />}
        {row.imageUsage && <RequestMetric label={t("usage.imagesCompleted")} value={formatFullNumber(row.imageUsage.generatedImages, locale)} />}
        {cacheShare != null && <RequestMetric label={t("usage.cachedShare")}
          value={formatNumber(cacheShare / 100, locale, { style: "percent", maximumFractionDigits: 1 })} />}
      </>}
      usage={<RequestTokenLedger row={row} />}
      technical={<RequestReceiptDetails row={row}>
        {local && row.requestId && <Button className="request-details-export" icon={<Download />}
          title={t("usage.exportDiagnosticsHint")} busy={busy === "request-diagnostics"}
          onClick={() => void perform("request-diagnostics", () => relayCommands.exportRequestDiagnostics(row.requestId!), undefined, { skipRefresh: true })}>
          {t("usage.exportDiagnostics")}
        </Button>}
      </RequestReceiptDetails>} />
  </Dialog>;
}

function RequestFailure({ row }: { row: UsageRow }) {
  const { t } = useTranslation();
  const recovery = requestRecoveryKey(row);
  const note = recovery && <span className="request-outcome-note">{t(recovery, { defaultValue: t("usage.recovery.unknown") })}</span>;
  if (requestStatusKind(row) === "cancelled") return <RequestFailureNotice warning message={note} />;
  return <section className="request-details-error" aria-label={t("usage.errorDetails")}>
    <RequestFailureNotice title={requestFailureTitle(row, t)} message={note} />
  </section>;
}
