import { useEffect, useRef, type ReactNode } from "react";
import { Search, X } from "../../components/Icons";
import { OptionMenu } from "../../components/OptionMenu";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";
import { ResourceCounts, type ResourceStat } from "./OwnerResourceSummary";
import { ResourceSelection } from "./ResourceSelection";
import "./connection-controls.css";

export type ConnectionFilter = {
  label: MessageKey;
  value: string;
  options: { value: string; label: string }[];
  onChange: (value: string) => void;
  prefix?: boolean;
};

export function ConnectionCommandButton({ label, hint = label, icon, pressed, disabled = false, danger = false, onClick }: {
  label: MessageKey; hint?: MessageKey; icon: ReactNode; pressed?: boolean;
  disabled?: boolean; danger?: boolean; onClick?: () => void;
}) {
  const { t } = useLocale();
  return <button className={`relay-icon-button${danger ? " danger-button" : ""}`} type="button"
    aria-label={t(label)} data-relay-tooltip={disabled ? undefined : t(hint)} aria-pressed={pressed}
    disabled={disabled} onClick={onClick}>{icon}</button>;
}

export function ConnectionControls({ stats, query, onQuery, filters = [], tools, selection, paged, layout, label = "connections.manageConnections" }: {
  stats?: ResourceStat[] | undefined;
  query: string;
  onQuery: (query: string) => void;
  filters?: ConnectionFilter[];
  tools?: ReactNode;
  selection?: { visible: number; count: number; toggleAll: () => void; clear: () => void; actions: ReactNode };
  paged?: boolean;
  layout?: "accounts" | undefined;
  label?: MessageKey;
}) {
  const { t, locale } = useLocale();
  const search = useRef<HTMLInputElement>(null);
  const selecting = !!selection?.count;
  const wasSelecting = useRef(false);
  useEffect(() => {
    if (wasSelecting.current && !selecting && document.activeElement === document.body && search.current?.getClientRects().length) {
      search.current.focus({ preventScroll: true });
    }
    wasSelecting.current = selecting;
  }, [selecting]);
  return <section className="owner-resource-controls owner-connection-controls" data-layout={layout} aria-label={t(label)}>
    {stats && <div className="owner-resource-summary-band"><ResourceCounts stats={stats} showLabels /></div>}
    <div className="owner-resource-toolbar owner-connection-toolbar">
      {selection && <ResourceSelection label={t("connections.selectAllVisibleConnections")}
        checked={selection.visible > 0 && selection.count === selection.visible} mixed={selecting && selection.count < selection.visible}
        disabled={!selection.visible} onChange={selection.toggleAll} />}
      <div className="owner-connection-command">
        <div className="owner-resource-filters" inert={selecting} aria-hidden={selecting || undefined}>
          <div className="owner-connection-query">
            <label className="owner-resource-search"><Search aria-hidden="true" />
              <input ref={search} type="search" aria-label={t(paged ? "connections.searchPage" : "connections.searchConnections")}
                placeholder={t(paged ? "connections.searchPage" : "common.search")} value={query}
                onChange={event => onQuery(event.currentTarget.value)} />
            </label>
          </div>
          {filters.length > 0 && <div className="owner-connection-facets">
            {filters.map(filter => {
              const name = t(filter.label);
              return <OptionMenu key={filter.label} label={name} value={filter.value} onChange={filter.onChange}
                triggerClassName={filter.value === "all" ? "" : "owner-connection-filter-active"}
                options={filter.prefix ? filter.options.map(option => ({ ...option,
                  shortLabel: t("connections.filterValue", { filter: name, value: option.label }),
                })) : filter.options} />;
            })}
          </div>}
          {tools && <div className="owner-resource-tools">{tools}</div>}
        </div>
        {selection && selecting && <div className="owner-connection-selected">
          <span role="status">{t("connections.selectedCount", { count: selection.count.toLocaleString(locale) })}</span>
          <div className="owner-resource-bulk" role="group" aria-label={t("connections.actionsForSelectedConnections")}>
            {selection.actions}
            <ConnectionCommandButton label="connections.clearSelection" icon={<X />} onClick={selection.clear} />
          </div>
        </div>}
      </div>
    </div>
  </section>;
}
