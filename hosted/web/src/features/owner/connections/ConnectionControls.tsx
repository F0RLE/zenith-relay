import { useRef, type ReactNode, type RefObject } from "react";
import { selectionState } from "@shared/collections/collectionHelpers";
import { activeInventoryFilterCount } from "@shared/connections/connectionInventory";
import { ConnectionToolbar } from "@shared/connections/ConnectionToolbar";
import { SelectionControl } from "@shared/ui/SelectionCheck";
import { Eye, EyeOff, Loader, RefreshCw, X } from "@/components/Icons";
import { OptionMenu } from "@/components/OptionMenu";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { ResourceCounts, type ResourceStat } from "./OwnerResourceSummary";
import type { LocalAccountIdentities } from "../accounts/useLocalAccountIdentities";
import "./connection-controls.css";

export type ConnectionFilter = {
  label: MessageKey;
  value: string;
  options: { value: string; label: string }[];
  onChange?: (value: string) => void;
  prefix?: boolean;
};

type ConnectionSelection = {
  visible: number;
  count: number;
  toggleAll?: () => void;
  clear?: () => void;
  actions?: ReactNode;
  selectLabel?: MessageKey;
  countLabel?: MessageKey;
  clearLabel?: MessageKey;
  visibleSelected?: number;
};

export type ConnectionRefresh = { run: () => void; disabled?: boolean; pending?: boolean; failure?: MessageKey | undefined };
export type AccountIdentityCommand = Pick<LocalAccountIdentities, "visible" | "available" | "busy" | "toggle">;

export function ConnectionCommandButton({ label, hint = label, icon, pressed, busy, disabled = false, unavailable, danger = false, dialog, onClick, ref }: {
  label: MessageKey; hint?: MessageKey; icon: ReactNode; pressed?: boolean | undefined;
  busy?: boolean; disabled?: boolean; unavailable?: MessageKey | undefined; danger?: boolean; dialog?: boolean; onClick?: (() => void) | undefined;
  ref?: RefObject<HTMLButtonElement | null>;
}) {
  const { t } = useLocale();
  const reason = unavailable && t(unavailable);
  return <button ref={ref} className={`relay-icon-button${danger ? " danger-button" : ""}`} type="button"
    aria-label={t(label)} aria-pressed={pressed} aria-busy={busy || undefined} aria-disabled={!!unavailable || undefined} aria-description={reason}
    data-relay-tooltip={disabled ? undefined : reason ?? t(hint)} data-relay-tooltip-press={reason ? "" : undefined}
    aria-haspopup={dialog && !unavailable ? "dialog" : undefined} disabled={disabled}
    onClick={unavailable ? undefined : onClick}>{icon}</button>;
}

export function AccountIdentityButton({ visible, available, busy, toggle }: AccountIdentityCommand) {
  return <ConnectionCommandButton label="connections.showAccountIdentities"
    hint={visible ? "connections.hideAccountIdentities" : "connections.showAccountIdentities"}
    icon={visible ? <EyeOff aria-hidden="true" /> : <Eye aria-hidden="true" />}
    pressed={visible} busy={busy} unavailable={!visible && !available ? "unavailable.server" : undefined} onClick={toggle} />;
}

export function ConnectionRefreshButton({ refresh, label = "connections.refreshConnections", unavailable = "connections.refreshUnavailable" }: {
  refresh?: ConnectionRefresh | undefined; label?: MessageKey; unavailable?: MessageKey;
}) {
  const { t } = useLocale();
  const hint = t(refresh ? refresh.failure ?? label : unavailable);
  return <button className="relay-icon-button" type="button" aria-label={t(label)}
    aria-busy={refresh?.pending || undefined} data-failed={refresh?.failure ? true : undefined}
    aria-disabled={!refresh || refresh.disabled || refresh.pending || undefined} aria-description={refresh && !refresh.failure ? undefined : hint}
    data-relay-tooltip={hint} data-relay-tooltip-press={refresh ? undefined : ""}
    onClick={() => { if (refresh && !refresh.disabled && !refresh.pending) refresh.run(); }}>
    {refresh?.pending ? <Loader className="spin" aria-hidden="true" /> : <RefreshCw aria-hidden="true" />}
  </button>;
}

export function ConnectionControls({ stats, query, onQuery, filters = [], tools, selection, paged, layout, searchRef,
  label = "connections.manageConnections", searchLabel = "connections.searchConnections", searchPlaceholder = "common.search" }: {
  stats?: ResourceStat[] | undefined;
  query: string;
  onQuery: (query: string) => void;
  filters?: ConnectionFilter[];
  tools?: ReactNode;
  selection?: ConnectionSelection | undefined;
  paged?: boolean | undefined;
  layout?: "accounts" | "proxies" | undefined;
  searchRef?: RefObject<HTMLInputElement | null>;
  label?: MessageKey;
  searchLabel?: MessageKey;
  searchPlaceholder?: MessageKey;
}) {
  const { t, locale } = useLocale();
  const clearSelection = useRef<HTMLButtonElement>(null);
  const searchOnly = !stats && !selection && !tools && filters.length === 0;
  return <section className="connection-controls owner-connection-controls"
    data-layout={layout ?? (searchOnly ? "search" : undefined)} aria-label={t(label)}>
    {stats && <div className="owner-resource-summary-band"><ResourceCounts stats={stats} showLabels /></div>}
    <ConnectionToolbar query={query} onQuery={onQuery} {...(searchRef && { searchRef })}
      searchLabel={t(paged ? "connections.searchPage" : searchLabel)}
      searchPlaceholder={t(paged ? "connections.searchPage" : searchPlaceholder)}
      selectAll={selection && <SelectionControl label={t(selection.selectLabel ?? "connections.selectAllVisibleConnections")}
        tooltip={t(selection.selectLabel ?? "connections.selectAllVisibleConnections")}
        {...selectionState(selection.visible, selection.visibleSelected ?? selection.count)}
        disabled={!selection.visible || !selection.toggleAll} onChange={() => selection.toggleAll?.()} />}
      filterToggle={filters.length > 1 ? { label: t("usage.filters"), active: activeInventoryFilterCount(filters.map(filter => filter.value)) } : undefined}
      filters={filters.length > 0 && filters.map(filter => {
        const name = t(filter.label);
        return <OptionMenu key={filter.label} label={name} value={filter.value} disabled={!filter.onChange}
          onChange={value => filter.onChange?.(value)}
          triggerClassName={filter.value === "all" ? "" : "connection-filter-active"}
          options={filter.prefix ? filter.options.map(option => ({ ...option,
            shortLabel: t("connections.filterValue", { filter: name, value: option.label }),
          })) : filter.options} />;
      })}
      actions={tools}
      selection={selection && selection.count > 0 ? {
        count: selection.count,
        label: t(selection.countLabel ?? "connections.selectedCount", { count: selection.count.toLocaleString(locale) }),
        actionsLabel: t("connections.actionsForSelectedConnections"),
        focusRef: clearSelection,
        actions: <>
          {selection.actions}
          {selection.clear && <ConnectionCommandButton ref={clearSelection} label={selection.clearLabel ?? "connections.clearSelection"}
            icon={<X />} onClick={selection.clear} />}
        </>,
      } : null} />
  </section>;
}
