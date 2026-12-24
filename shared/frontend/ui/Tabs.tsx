import type { ComponentPropsWithRef, KeyboardEvent, ReactNode } from "react";

type GroupButtonProps = Pick<ComponentPropsWithRef<"button">, "aria-disabled" | "ref"> & {
  "data-relay-tooltip"?: string | undefined;
};

export function Tabs<Id extends string | number>({ value, items, onChange, label, orientation = "horizontal", panelId,
  idPrefix = panelId, className = "relay-tabs", initialFocus, disabled, buttonGroup }: {
  value: Id | undefined;
  items: readonly { id: Id; label: string; icon?: ReactNode; hint?: string }[];
  onChange: (itemId: Id) => void;
  label: string;
  orientation?: "horizontal" | "vertical";
  panelId?: string;
  idPrefix?: string;
  className?: string;
  initialFocus?: boolean;
  disabled?: boolean | undefined;
  buttonGroup?: (selected: boolean) => GroupButtonProps;
}) {
  const selectAdjacent = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    const nextKey = orientation === "vertical" ? "ArrowDown" : "ArrowRight";
    const previousKey = orientation === "vertical" ? "ArrowUp" : "ArrowLeft";
    const direction = event.key === nextKey ? 1 : event.key === previousKey ? -1 : 0;
    const nextIndex = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1 : direction ? (index + direction + items.length) % items.length : -1;
    if (nextIndex < 0 || disabled) return;
    event.preventDefault();
    const nextItem = items[nextIndex];
    if (!nextItem) return;
    onChange(nextItem.id);
    event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="tab"]')[nextIndex]?.focus();
  };
  return <div className={className} role={buttonGroup ? "group" : "tablist"} aria-label={label} aria-orientation={buttonGroup ? undefined : orientation}>
    {items.map((item, index) => {
      const selected = value === item.id;
      return <button key={item.id} type="button" className={selected ? "active" : undefined}
        id={idPrefix ? `${idPrefix}-${item.id}` : undefined} aria-controls={panelId}
        disabled={disabled} data-initial-focus={initialFocus && selected ? "" : undefined} data-relay-tooltip={item.hint}
        role={buttonGroup ? undefined : "tab"} aria-label={buttonGroup ? undefined : item.label}
        aria-selected={buttonGroup ? undefined : selected} tabIndex={buttonGroup ? undefined : selected ? 0 : -1}
        aria-pressed={buttonGroup ? selected : undefined}
        onClick={() => onChange(item.id)}
        onKeyDown={buttonGroup ? undefined : event => selectAdjacent(event, index)}
        {...buttonGroup?.(selected)}>
        {item.icon}{item.label}
      </button>;
    })}
  </div>;
}
