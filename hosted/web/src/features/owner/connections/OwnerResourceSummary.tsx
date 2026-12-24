import { useMemo, type ReactNode } from "react";
import { Activity, ArrowUpRight, Wallet } from "@/components/Icons";
import { ownerAccountTotals, type OwnerAccountValueEntry } from "../accounts/accountPresentation";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";

export type ResourceStat = { label: MessageKey; value: number | null; icon: ReactNode; tone?: "ready" | "warning" | "error" | "muted" };

export function ResourceCounts({ stats, showLabels = false, label = "account.connectionInventory" }: {
  stats: ResourceStat[]; showLabels?: boolean; label?: MessageKey;
}) {
  const { t, locale } = useLocale();
  return <dl className="owner-resource-summary" aria-label={t(label)}>{stats.map(stat => <div key={stat.label} tabIndex={0} data-tone={stat.tone} data-relay-tooltip={t(stat.label)}>
    <dt>{stat.icon}<span className="sr-only">{t(stat.label)}</span></dt>
    <dd>{stat.value === null ? <><span aria-hidden="true">—</span><span className="sr-only">{t("common.unknown")}</span></>
      : stat.value.toLocaleString(locale)}</dd>
    {showLabels && <span className="owner-resource-stat-label" aria-hidden="true">{t(stat.label)}</span>}
  </div>)}</dl>;
}

export function OwnerResourceSummary({ stats, economics, label }: {
  stats: ResourceStat[]; label: MessageKey; economics?: { accounts: readonly OwnerAccountValueEntry[]; nowMs: number } | undefined;
}) {
  return <div className="owner-resource-summary-band" data-values={!!economics || undefined}>
    <ResourceCounts stats={stats} label={label} />
    {economics && <ResourceEconomics {...economics} />}
  </div>;
}

function ResourceEconomics({ accounts, nowMs }: {
  accounts: readonly OwnerAccountValueEntry[]; nowMs: number;
}) {
  const { t, locale } = useLocale();
  const total = useMemo(() => ownerAccountTotals(accounts, nowMs, locale), [accounts, nowMs, locale]);
  return <dl className="owner-resource-economics" aria-label={t("account.accountApiEquivalents")}>
      <div tabIndex={0} data-relay-tooltip={t("account.summaryUsageHint", { known: total.usageCount, total: total.accountCount })}>
        <dt><Activity aria-hidden="true" /><span className="sr-only">{t("account.apiEquivalentUsage")}</span></dt><dd>{total.used}</dd>
      </div>
      <div tabIndex={0} data-relay-tooltip={t("account.summaryRemainingHint", { known: total.remainingCount, total: total.remainingTotalCount })}>
        <dt><Wallet aria-hidden="true" /><span className="sr-only">{t("account.apiEquivalentRemaining")}</span></dt><dd>{total.remaining}</dd>
      </div>
      <div tabIndex={0} data-paid={total.paid || undefined} data-relay-tooltip={t("account.summaryPaybackHint", { known: total.purchaseCount, total: total.accountCount })}>
        <dt><ArrowUpRight aria-hidden="true" /><span className="sr-only">{t("account.payback")}</span></dt><dd>{total.payback}</dd>
      </div>
  </dl>;
}
