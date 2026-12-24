import type { ComponentProps, ReactNode } from "react";
import { Coins } from "@shared/ui/Icons";
import { inventorySummaryStats } from "@shared/connections/summaryStats";
import { useTranslation } from "react-i18next";
import { ConnectionToolbar as SharedConnectionToolbar } from "@shared/connections/ConnectionToolbar";
import { SelectionControl } from "@shared/ui/SelectionCheck";
import "./connection-controls.css";

export function ConnectionInventorySummary({
  className = "",
  label,
  totalIcon,
  totalCount,
  inPoolCount,
  errorCount,
  errorFilter,
  disabledCount,
  credits = null,
}: {
  className?: string;
  label: string;
  totalIcon: ReactNode;
  totalCount: number;
  inPoolCount: number;
  errorCount: number;
  errorFilter?: { active: boolean; toggle: () => void };
  disabledCount: number;
  credits?: string | null;
}) {
  const { t } = useTranslation();
  const stats = inventorySummaryStats({ total: totalCount, inPool: inPoolCount, withErrors: errorCount, disabled: disabledCount }, {
    total: "accounts.summary.total", inPool: "accounts.summary.inPool", errors: "accounts.summary.errors", disabled: "accounts.summary.disabled",
  }, totalIcon);
  return <div className={`relay-status-summary ${className}`.trim()} role="group" aria-label={label} data-has-provider-credits={credits != null}>
    {stats.map(stat => {
      const content = <>{stat.icon}<strong>{stat.value}</strong><span>{t(stat.label)}</span></>;
      return <div key={stat.id} data-tone={"tone" in stat ? stat.tone : undefined}>
        {stat.id === "errors" && errorFilter && stat.value > 0
          ? <button type="button" className="connection-error-filter" aria-pressed={errorFilter.active}
              data-relay-tooltip={t("accounts.errorsOnly")} onClick={errorFilter.toggle}>{content}</button>
          : content}
      </div>;
    })}
    {credits != null ? (
      <div data-summary="provider-credits" data-relay-tooltip={t("pool.totalProviderCreditsHint")}>
        <Coins aria-hidden /><strong>{credits}</strong><span>{t("pool.totalProviderCredits")}</span>
      </div>
    ) : null}
  </div>;
}

export function ConnectionToolbar({
  selectAll,
  selection,
  ...props
}: {
  selectAll: ComponentProps<typeof SelectionControl>;
  selection: { count: number; actions: ReactNode } | null;
} & Omit<ComponentProps<typeof SharedConnectionToolbar>, "selectAll" | "selection" | "searchLabel">) {
  const { t } = useTranslation();
  return <SharedConnectionToolbar {...props} searchLabel={t("common.search")}
    selectAll={<SelectionControl {...selectAll} tooltip={selectAll.label} />}
    selection={selection && { ...selection, label: t("accounts.selectedCount", { count: selection.count }) }} />;
}
