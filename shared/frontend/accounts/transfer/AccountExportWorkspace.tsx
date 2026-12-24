import { useId, type ReactNode } from "react";
import { countInScope } from "../../collections/collectionHelpers";
import { SelectionCheck, SelectionControl } from "../../ui/SelectionCheck";
import "./account-export.css";

type ExportMethod = { id: string; label: string; selectable: boolean; hint?: string | undefined };
export type ExportAccountGroup = { id: string; label: string; selectLabel: string; methods: readonly ExportMethod[] };

const selectableIds = (group: ExportAccountGroup) => group.methods.filter(method => method.selectable).map(method => method.id);

export function AccountExportSelection({ groups, selected, disabled, labels, onChange }: {
  groups: readonly ExportAccountGroup[];
  selected: ReadonlySet<string>;
  disabled: boolean;
  labels: {
    region: string; heading: string; selectAll: string; empty: string;
    count: (selected: number, total: number) => string;
  };
  onChange: (ids: readonly string[], enabled: boolean) => void;
}) {
  const ids = groups.flatMap(selectableIds);
  return <section className="account-export-selection" aria-label={labels.region}>
    <div className="account-export-selection-heading">
      <label className="account-export-select-all">
        <SelectionCheck label={labels.selectAll} selected={selected} ids={ids}
          initialFocus disabled={disabled} onChange={enabled => onChange(ids, enabled)} />
        <span>{labels.heading}</span>
      </label>
      <span className="account-export-count" aria-live="polite">{labels.count(countInScope(ids, selected, id => id), ids.length)}</span>
    </div>
    {groups.length ? <ul className="account-export-list">
      {groups.map(group => {
        const single = group.methods.length === 1 ? group.methods[0] : undefined;
        const ids = selectableIds(group);
        return <li key={group.id}>
          <div role="group" aria-label={group.label} className="account-export-item">
            <label className="account-export-item-choice" data-relay-tooltip={single?.hint}
              tabIndex={single && !single.selectable ? 0 : undefined}>
              <SelectionCheck label={group.selectLabel} selected={selected} ids={ids} disabled={disabled}
                onChange={enabled => onChange(ids, enabled)} />
              <span className="account-export-item-name" data-relay-tooltip={group.label}>{group.label}</span>
              {single && <span className="account-export-item-method">{single.label}</span>}
            </label>
            {!single && <div className="account-export-methods">
              {group.methods.map(method => <label className="account-export-method" key={method.id}
                data-relay-tooltip={method.hint} tabIndex={method.selectable ? undefined : 0}>
                <SelectionControl as="span" label={method.label} checked={method.selectable && selected.has(method.id)}
                  disabled={disabled || !method.selectable} onChange={enabled => onChange([method.id], enabled)} />
                <span>{method.label}</span>
              </label>)}
            </div>}
          </div>
        </li>;
      })}
    </ul> : <p className="account-export-empty" role="status">{labels.empty}</p>}
  </section>;
}

export function AccountExportSettings({ label, value, hint, children }: {
  label: string; value: ReactNode; hint?: string; children?: ReactNode;
}) {
  return <div className="account-export-settings">
    <div className="account-export-format" data-relay-tooltip={hint}>
      <span>{label}</span>{value}
    </div>
    {children}
  </div>;
}

export function exportPasswordReady(value: string) {
  return [...value.trim()].length >= 12 && new TextEncoder().encode(value).length <= 1024;
}

export function AccountExportPassword({ label, hint, value, disabled, onChange }: {
  label: string; hint?: string; value: string; disabled: boolean; onChange: (value: string) => void;
}) {
  const id = useId();
  return <div className="account-export-password">
    <label htmlFor={id}>{label}</label>
    <input id={id} type="password" autoComplete="new-password" required maxLength={1024} value={value} disabled={disabled}
      aria-describedby={hint ? `${id}-hint` : undefined} onChange={event => onChange(event.currentTarget.value)} />
    {hint && <small id={`${id}-hint`}>{hint}</small>}
  </div>;
}

export function AccountExportFooter({ cancel, copy, download }: {
  cancel: ReactNode; copy?: ReactNode; download: ReactNode;
}) {
  return <div className="account-export-actions">{cancel}{copy}{download}</div>;
}
