import { useLayoutEffect, useRef } from "react";
import { countInScope, selectionState } from "../collections/collectionHelpers";
import { Check, Minus, Square } from "./Icons";
import "./selection-control.css";

export function SelectionControl({
  as: Root = "label", label, describedBy, tooltip, checked, mixed = false, disabled, initialFocus, onChange,
}: {
  as?: "label" | "span";
  label: string;
  describedBy?: string;
  tooltip?: string;
  checked: boolean;
  mixed?: boolean;
  disabled?: boolean;
  initialFocus?: boolean;
  onChange: (checked: boolean) => void;
}) {
  const ref = useRef<HTMLInputElement>(null);
  useLayoutEffect(() => { if (ref.current) ref.current.indeterminate = mixed; }, [mixed]);
  const state = mixed ? "mixed" : checked ? "checked" : "unchecked";
  const Mark = mixed ? Minus : checked ? Check : Square;
  return <Root className="relay-selection-control" data-state={state}>
    <input type="checkbox" ref={ref} aria-label={label} aria-describedby={describedBy} aria-checked={mixed ? "mixed" : checked}
      data-relay-tooltip={tooltip} disabled={disabled} checked={checked} data-initial-focus={initialFocus || undefined}
      onChange={event => onChange(event.currentTarget.checked)} />
    <span className="relay-selection-mark" aria-hidden="true">
      <Mark />
    </span>
  </Root>;
}

export function SelectionCheck({ label, selected, ids, disabled, initialFocus, onChange }: {
  label: string;
  selected: ReadonlySet<string>;
  ids: readonly string[];
  disabled: boolean;
  initialFocus?: boolean;
  onChange: (checked: boolean) => void;
}) {
  const { checked, mixed } = selectionState(ids.length, countInScope(ids, selected, id => id));
  return <SelectionControl as="span" label={label} checked={checked} mixed={mixed}
    disabled={disabled || !ids.length} initialFocus={!!initialFocus && ids.length > 0} onChange={onChange} />;
}
