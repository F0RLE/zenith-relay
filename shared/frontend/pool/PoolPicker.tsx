import { useEffect, useRef, useState, type ReactNode } from "react";
import type { selectionState } from "../collections/collectionHelpers";
import { useIdSelection } from "../hooks/useIdSelection";
import type { ConnectionStatusTone } from "../connections/connectionStatus";
import { CheckCheck, CirclePause, CircleX, Clock3, Cloud, Info, Link, Search, Server, UserRound } from "../ui/Icons";
import { poolPickerModel, type HealthFilter, type PoolPickerEntry, type PoolPickerView } from "./poolPickerModel";
import "./member-state.css";
export type { PoolPickerView } from "./poolPickerModel";

const views = ["all", "accounts", "sources", "selected"] as const;
const tabIcons = { all: <Link />, accounts: <UserRound />, sources: <Server />, selected: <CheckCheck /> };
const rowIcons = { account: <UserRound />, api: <Cloud />, warning: <Clock3 />, error: <CircleX />, info: <Info />, disabled: <CirclePause /> };

export function usePoolPicker<T extends PoolPickerEntry>(entries: readonly T[], options: {
  unknownPlan: string; locale?: string; separateKinds?: boolean | undefined;
}) {
  const { selectedIds, clear, toggle, setInScope } = useIdSelection();
  const [view, setView] = useState<PoolPickerView>("all");
  const [query, setQuery] = useState("");
  const [plan, setPlan] = useState("all");
  const [health, setHealth] = useState<HealthFilter>("all");
  const listRef = useRef<HTMLDivElement>(null);
  const { activeHealth, healthOptions, listedCount, shownIds, ...model } =
    poolPickerModel(entries, selectedIds, { ...options, view, query, plan, health });
  const { activePlan } = model;
  useEffect(() => { listRef.current?.scrollTo({ top: 0 }); }, [view, query, activePlan, activeHealth]);
  useEffect(() => { if (health !== activeHealth) setHealth(activeHealth); }, [health, activeHealth]);
  return {
    ...model, view, setView, query, setQuery, setPlan, listRef, clear, toggle,
    health: { active: activeHealth, select: setHealth, options: healthOptions, count: listedCount },
    toggleShown: (checked: boolean) => { if (model.canToggleShown) setInScope(shownIds, checked); },
  };
}

export function PoolPickerTabs({ label, items, active, select, selectedCount, sourcesOnly = false, initialFocus = false }: {
  label: string; items: Record<PoolPickerView, string>;
  active: PoolPickerView; select: (view: PoolPickerView) => void;
  selectedCount: string | null; sourcesOnly?: boolean; initialFocus?: boolean;
}) {
  const tabs: readonly PoolPickerView[] = sourcesOnly ? ["all", "selected"] : views;
  return <nav className="pool-picker-tabs" aria-label={label}>{tabs.map(id => {
    const item = sourcesOnly && id === "all" ? "sources" : id;
    return <button type="button" key={id} aria-pressed={active === id}
      data-initial-focus={(initialFocus && active === id) || undefined} onClick={() => select(id)}>
      {tabIcons[item]}<span>{items[item]}</span>
      {id === "selected" && selectedCount && <small>{selectedCount}</small>}
    </button>;
  })}</nav>;
}

export function PoolPickerToolbar({ search, filter, selection, health, healthLabel }: {
  search: { label: string; placeholder: string; query: string; onQuery: (query: string) => void; initialFocus?: boolean };
  filter: ReactNode;
  selection: ReturnType<typeof selectionState> & { disabled: boolean; label: string; toggle: (checked: boolean) => void; clear: ReactNode };
  health: ReturnType<typeof usePoolPicker>["health"];
  healthLabel: (key: HealthFilter | "label") => string;
}) {
  return <div className="pool-picker-toolbar">
    <label className="pool-picker-search"><Search />
      <input type="search" data-initial-focus={search.initialFocus || undefined} aria-label={search.label}
        placeholder={search.placeholder} value={search.query} onChange={event => search.onQuery(event.currentTarget.value)} />
    </label>
    {filter}
    <div className="pool-picker-selection">
      <label>
        <input type="checkbox" ref={node => { if (node) node.indeterminate = selection.mixed; }}
          checked={selection.checked} disabled={selection.disabled} onChange={event => selection.toggle(event.currentTarget.checked)} />
        <span>{selection.label}</span>
      </label>
      {selection.clear}
    </div>
    {health.options.length > 1 && <div className="pool-picker-health" role="group" aria-label={healthLabel("label")}>
      {[{ health: "all" as const, count: health.count }, ...health.options].map(({ health: key, count }) =>
        <button key={key} type="button" aria-pressed={health.active === key} data-health={key} onClick={() => health.select(key)}>
          <span>{healthLabel(key)}</span><small>{count}</small>
        </button>)}
    </div>}
  </div>;
}

export function PoolPickerRow({ kind, name, detail, status, statusLabel, badge,
  checked, disabled, onChange, unavailable, label = name, description = detail ? `${statusLabel} · ${detail}` : statusLabel }: {
  kind: "account" | "api"; name: string; detail?: string | null | undefined;
  status: ConnectionStatusTone; statusLabel: string; badge?: ReactNode;
  checked: boolean; disabled: boolean; onChange: () => void;
  label?: string; description?: string; unavailable?: string | undefined;
}) {
  const icon = rowIcons[status === "ready" || status === "saved" ? kind : status];
  return <label className="pool-picker-option" data-selected={checked}>
    <span className="pool-picker-state" data-status={status} data-relay-tooltip={statusLabel} aria-hidden>{icon}</span>
    <span className="pool-picker-copy">
      <strong data-relay-tooltip={name}>{name}</strong>
      {detail && <small data-relay-tooltip={detail}>{detail}</small>}
      {badge}
    </span>
    <span className="pool-picker-action" data-relay-tooltip={unavailable}>
      <input className="pool-picker-check" type="checkbox" aria-label={label} aria-description={description}
        data-relay-tooltip={unavailable ? undefined : description} checked={checked} disabled={disabled} onChange={onChange} />
    </span>
  </label>;
}
