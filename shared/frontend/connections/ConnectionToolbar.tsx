import { useEffect, useId, useRef, useState, type ReactNode, type RefObject } from "react";
import { Search, SlidersHorizontal } from "../ui/Icons";
import { useSelectionBar } from "./useSelectionBar";
import "./connection-toolbar.css";

export function ConnectionToolbar({
  query, onQuery, searchLabel, searchPlaceholder, searchRef, selectAll, filters, filterToggle, actions, selection,
}: {
  query: string;
  onQuery: (value: string) => void;
  searchLabel: string;
  searchPlaceholder?: string;
  searchRef?: RefObject<HTMLInputElement | null>;
  selectAll?: ReactNode;
  filters?: ReactNode;
  filterToggle?: { label: string; active: number } | undefined;
  actions?: ReactNode;
  selection?: {
    count: number;
    label: string;
    actions: ReactNode;
    actionsLabel?: string;
    focusRef?: RefObject<HTMLElement | null>;
  } | null;
}) {
  const fallbackSearch = useRef<HTMLInputElement>(null);
  const search = searchRef ?? fallbackSearch;
  const count = selection?.count ?? 0;
  const bar = useSelectionBar(count > 0);
  const toggle = useRef<HTMLButtonElement>(null);
  const filtersId = useId();
  const [expanded, setExpanded] = useState(false);
  const previousCount = useRef(0);
  const selectionFocus = selection?.focusRef;
  useEffect(() => {
    if (previousCount.current > count && document.activeElement === document.body) {
      const target = count ? selectionFocus?.current : search.current;
      if (target?.getClientRects().length) target.focus({ preventScroll: true });
    }
    previousCount.current = count;
  }, [count, search, selectionFocus]);

  return <div ref={bar} className="connection-command-bar" data-selection={count > 0} data-select-all={!!selectAll || undefined}>
    {selectAll && <div className="connection-select-all">{selectAll}</div>}
    {/* Keep the resting row's height while bulk actions replace it. */}
    <div className="connection-command-row" inert={count > 0} onKeyDown={event => {
      if (event.key !== "Escape" || event.defaultPrevented || !expanded || !toggle.current?.offsetWidth) return;
      event.stopPropagation();
      setExpanded(false);
      toggle.current.focus({ preventScroll: true });
    }}>
      <label className="search-field connection-command-search">
        <Search />
        <input ref={search} type="search" aria-label={searchLabel}
          placeholder={searchPlaceholder ?? searchLabel} value={query} onChange={event => onQuery(event.currentTarget.value)} />
      </label>
      {filters && filterToggle && <button ref={toggle} type="button" className="relay-icon-button connection-filter-toggle"
        aria-label={filterToggle.active ? `${filterToggle.label} (${filterToggle.active})` : filterToggle.label}
        aria-controls={filtersId} aria-expanded={expanded}
        data-active={filterToggle.active > 0 || undefined} onClick={() => setExpanded(value => !value)}>
        <SlidersHorizontal aria-hidden />
        {filterToggle.active > 0 && <small>{filterToggle.active}</small>}
      </button>}
      {filters && <div id={filtersId} className="connection-command-filters">{filters}</div>}
      {actions && <div className="connection-command-actions">{actions}</div>}
    </div>
    {selection && count > 0 && <div className="connection-command-row connection-command-selection">
      <span role="status">{selection.label}</span>
      <div className="connection-command-actions" role="group" aria-label={selection.actionsLabel}>{selection.actions}</div>
    </div>}
  </div>;
}
