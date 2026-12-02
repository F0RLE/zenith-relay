import type { ReactNode } from "react";
import { Ban, Bot, CircleAlert, CircleCheck, Clock3 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { formatTokenSpeed } from "../../usageSpeed";
import { formatCompactNumber, formatFullNumber } from "../../usageTotals";
import type { UsageRow } from "./usageData";
import { requestStatusKind } from "./usageReportFormat";

export function RequestDetailMetric({ label, value }: { label: string; value: ReactNode }) {
  return <div className="request-details-metric"><dt>{label}</dt><dd>{value}</dd></div>;
}

export function SpeedValue({ value, locale, unit }: { value: number | null; locale: string; unit: string }) {
  const { t } = useTranslation();
  return <span className="usage-speed-value" data-relay-tooltip={t("usage.generationSpeedHint")}>{formatTokenSpeed(value, locale, unit)}</span>;
}

export function RequestStatusGlyph({ row }: { row: Pick<UsageRow, "success" | "requestOrigin" | "errorCategory" | "httpStatus" | "routing"> }) {
  const status = requestStatusKind(row);
  const Icon = row.requestOrigin ? Bot : status === "success" ? CircleCheck
    : status === "pending" ? Clock3 : status === "cancelled" ? Ban : CircleAlert;
  return <Icon aria-hidden />;
}

export function CompactNumber({ value, locale }: { value: number; locale: string }) {
  return <span data-relay-tooltip={formatFullNumber(value, locale)}>{formatCompactNumber(value, locale)}</span>;
}
