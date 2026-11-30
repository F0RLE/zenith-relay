import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { UsageGroup, UsageTotals } from "../../api/types";
import { EmptyState } from "../../components/Ui";
import { observedTokensPerSecond } from "../../usageSpeed";
import { formatCompactNumber, formatFullNumber } from "../../usageTotals";
import { CONNECTION_COLUMN_IDS, MODEL_COLUMN_IDS, reorderColumns, shiftColumn, useColumnDrag, useStoredColumnOrder } from "./useColumnLayout";
import type { AggregateColumnId } from "./useColumnLayout";
import { formatUsageApiEquivalent } from "./usageFormatting";
import { formatTiming } from "./usageReportFormat";
import { SpeedValue, CompactNumber } from "./usageReportParts";

function TokenBreakdown({ totals, locale }: { totals: UsageTotals; locale: string }) {
  const { t } = useTranslation();
  const cacheWrites = totals.cacheWriteInputTokens ?? 0;
  return <div className="usage-token-breakdown">
    <span data-relay-tooltip={`${t("usage.inputTokens")}: ${formatFullNumber(totals.inputTokens, locale)}`}>
      <small>{t("usage.inputShort")}</small>{formatCompactNumber(totals.inputTokens, locale)}
    </span>
    <span data-relay-tooltip={`${t("usage.outputTokens")}: ${formatFullNumber(totals.outputTokens, locale)}`}>
      <small>{t("usage.outputShort")}</small>{formatCompactNumber(totals.outputTokens, locale)}
    </span>
    <span data-relay-tooltip={`${t("usage.cachedInputTokens")}: ${totals.cachedInputSamples ? formatFullNumber(totals.cachedInputTokens, locale) : t("common.unknown")}`}>
      <small>{t("usage.cachedShort")}</small>{totals.cachedInputSamples ? formatCompactNumber(totals.cachedInputTokens, locale) : "—"}
    </span>
    {totals.cacheWriteInputSamples ? <span data-relay-tooltip={`${t("usage.cacheWriteInputTokens")}: ${formatFullNumber(cacheWrites, locale)}`}>
      <small>{t("usage.cacheWriteShort")}</small>{formatCompactNumber(cacheWrites, locale)}
    </span> : null}
    <span data-relay-tooltip={`${t("usage.reasoningTokens")}: ${formatFullNumber(totals.reasoningTokens, locale)}`}>
      <small>{t("usage.reasoningShort")}</small>{formatCompactNumber(totals.reasoningTokens, locale)}
    </span>
  </div>;
}

export function AggregateView({ groups, field, labelForGroup }: {
  groups: UsageGroup[];
  field: "model" | "connection";
  labelForGroup?: (group: UsageGroup) => string;
}) {
  const { t, i18n } = useTranslation();
  const language = i18n.language;
  const locale = i18n.resolvedLanguage ?? language;
  const defaults: readonly AggregateColumnId[] = field === "model" ? MODEL_COLUMN_IDS : CONNECTION_COLUMN_IDS;
  const [order, setOrder] = useStoredColumnOrder(`relay.usage.${field}ColumnOrder.v2`, defaults);
  const moveColumn = (column: AggregateColumnId, target: AggregateColumnId, after: boolean) => setOrder((previousOrder) => reorderColumns(previousOrder, column, target, after));
  const moveColumnBy = (column: AggregateColumnId, offset: number) => setOrder((previousOrder) => shiftColumn(previousOrder, column, offset));
  const { bind, drag } = useColumnDrag(moveColumn, moveColumnBy);
  const columns: Record<AggregateColumnId, { label: string; cell: (totals: UsageTotals, name: string) => ReactNode }> = {
    name: { label: field === "model" ? t("common.model") : t("usage.poolMember"), cell: (_, name) => <span className="usage-aggregate-name" data-relay-tooltip={name}>{name}</span> },
    requests: { label: t("usage.clientRequests"), cell: (totals) => <CompactNumber value={totals.requests} locale={language} /> },
    success: { label: t("common.success"), cell: (totals) => totals.requests ? `${Math.round(totals.successfulRequests / totals.requests * 100)}%` : "—" },
    breakdown: { label: t("usage.tokens"), cell: (totals) => <TokenBreakdown totals={totals} locale={language} /> },
    total: { label: t("usage.totalTokens"), cell: (totals) => <CompactNumber value={totals.totalTokens} locale={language} /> },
    speed: { label: t("usage.generationSpeedShort"), cell: (totals) => <SpeedValue value={observedTokensPerSecond(totals.generationOutputTokens, totals.generationMs)} locale={locale} unit={t("usage.tokensPerSecondUnit")} /> },
    timing: { label: t("usage.timing"), cell: (totals) => formatTiming(totals.ttftSamples ? Math.round(totals.ttftMs / totals.ttftSamples) : null, Math.round(totals.latencyMs / totals.requests), locale, t) },
    input: { label: t("usage.inputTokens"), cell: (totals) => <CompactNumber value={totals.inputTokens} locale={language} /> },
    output: { label: t("usage.outputTokens"), cell: (totals) => <CompactNumber value={totals.outputTokens} locale={language} /> },
    cache: { label: t("usage.cachedInputTokens"), cell: (totals) => totals.cachedInputSamples ? <CompactNumber value={totals.cachedInputTokens} locale={language} /> : "—" },
    equivalent: { label: t("usage.value"), cell: (totals) => formatUsageApiEquivalent(totals.apiEquivalent, language) },
  };
  if (!groups.length) return <EmptyState title={t("usage.emptyTitle")} description={t("usage.empty")} />;
  return <div className="relay-table-wrap">
    <table className={`relay-table usage-aggregate-table usage-sortable-table ${field === "connection" ? "usage-connections-table" : "usage-models-table"}`}>
      <colgroup>{order.map((columnId) => <col key={columnId} data-column={columnId} />)}</colgroup>
      <thead><tr>{order.map((columnId) => <th key={columnId} data-column={columnId} data-dragging={drag?.column === columnId ? "true" : undefined} data-drop={drag?.target === columnId && drag.column !== columnId ? (drag.after ? "after" : "before") : undefined}>
        <button type="button" className="usage-column-heading" aria-label={t("usage.moveColumn", { column: columns[columnId].label })} {...bind(columnId)}><span>{columns[columnId].label}</span></button>
      </th>)}</tr></thead>
      <tbody>{groups.map((group) => {
        const label = labelForGroup ? labelForGroup(group) : group.label;
        const name = label || group.key || t("common.unknown");
        return <tr key={group.key}>{order.map((columnId) => <td key={columnId} data-column={columnId} data-label={columns[columnId].label}>{columns[columnId].cell(group.totals, name)}</td>)}</tr>;
      })}</tbody>
    </table>
  </div>;
}
