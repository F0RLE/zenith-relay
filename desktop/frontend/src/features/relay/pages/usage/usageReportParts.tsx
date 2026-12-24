import type { TFunction } from "i18next";
import { Ban, Bot } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { RequestStatusGlyph } from "@shared/usage/RequestStatus";
import { formatTokenSpeed } from "@/features/relay/usageSpeed";
import { formatCompactNumber, formatFullNumber } from "@/features/relay/usageTotals";
import type { UsageRow } from "./usageData";
import { requestStatusHint, requestStatusKind } from "./usageReportFormat";

export function SpeedValue({ value, estimate }: { value: number | null; estimate?: boolean }) {
  const { t, i18n } = useTranslation();
  return <span className="usage-speed-value" data-relay-tooltip={t(estimate ? "usage.outputSpeedHint" : "usage.averageSpeedHint")}>
    {estimate && "≈ "}{formatTokenSpeed(value, i18n.resolvedLanguage ?? i18n.language, t("usage.tokensPerSecondUnit"))}
  </span>;
}

const requestIcons = {
  success: <RequestStatusGlyph tone="completed" />,
  pending: <RequestStatusGlyph tone="running" />,
  warning: <RequestStatusGlyph tone="warning" />,
  error: <RequestStatusGlyph tone="failed" />,
  cancelled: <Ban aria-hidden />,
};

export function requestIndicator(row: UsageRow, t: TFunction) {
  const status = requestStatusKind(row);
  return { status, hint: requestStatusHint(row, t), icon: row.requestOrigin ? <Bot aria-hidden /> : requestIcons[status] } as const;
}

export function CompactNumber({ value, locale }: { value: number; locale: string }) {
  return <span data-relay-tooltip={formatFullNumber(value, locale)}>{formatCompactNumber(value, locale)}</span>;
}
