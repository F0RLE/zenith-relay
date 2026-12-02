import { useId, useLayoutEffect, useRef, type ReactNode } from "react";
import { ChevronRight, Search } from "lucide-react";
import { useTranslation } from "react-i18next";
import "./accountTransfer.css";

export function SelectionCheck({ label, selected, ids, disabled, onChange }: {
  label: string; selected: ReadonlySet<string>; ids: readonly string[]; disabled: boolean; onChange: (checked: boolean) => void;
}) {
  const ref = useRef<HTMLInputElement>(null);
  const count = ids.filter((id) => selected.has(id)).length;
  const all = ids.length > 0 && count === ids.length;
  const mixed = count > 0 && !all;
  useLayoutEffect(() => { if (ref.current) ref.current.indeterminate = mixed; }, [mixed]);
  return <input type="checkbox" ref={ref} aria-label={label} aria-checked={mixed ? "mixed" : all}
    disabled={disabled || !ids.length} checked={all} onChange={(event) => onChange(event.target.checked)} />;
}

export function SelectionBar({ title, selected, ids, visibleIds = ids, label, search, disabled, onChange }: {
  title: string; selected: ReadonlySet<string>; ids: readonly string[];
  visibleIds?: readonly string[];
  search?: ReactNode;
  label: string; disabled: boolean; onChange: (checked: boolean) => void;
}) {
  const { t } = useTranslation();
  const count = ids.filter((id) => selected.has(id)).length;
  return <div className="transfer-list-heading">
    {ids.length > 0 ? <label className="transfer-select-all" data-relay-tooltip={label}>
      <SelectionCheck {...{ label, selected, disabled, onChange }} ids={visibleIds} />
      <strong>{title}</strong>
    </label> : <strong>{title}</strong>}
    {ids.length > 0 && <span className="transfer-count" aria-live="polite">{t("accounts.importReadyHint", { selected: count, total: ids.length })}</span>}
    {search}
  </div>;
}

export function TransferSearch({ value, onChange }: { value: string; onChange: (value: string) => void }) {
  const { t } = useTranslation();
  return <label className="transfer-search">
    <Search aria-hidden /><input type="search" aria-label={t("accounts.transferSearch")}
      placeholder={t("accounts.transferSearch")} value={value} onChange={(event) => onChange(event.target.value)} />
  </label>;
}

export function TransferDisclosure({ label, icon, children }: { label: string; icon: ReactNode; children: ReactNode }) {
  return <details className="transfer-disclosure">
    <summary>{icon}<span>{label}</span><ChevronRight aria-hidden /></summary>
    {children}
  </details>;
}

export function TransferOption({ label, hint, checked, onChange, disabled, revealHint = false }: {
  label: string; hint: string; checked: boolean; onChange: (checked: boolean) => void; disabled: boolean; revealHint?: boolean;
}) {
  const hintId = useId();
  return <div className="transfer-option">
    <label data-relay-tooltip={hint}>
      <input type="checkbox" checked={checked} disabled={disabled} aria-describedby={hintId}
        onChange={(event) => onChange(event.target.checked)} />
      <span>{label}</span>
    </label>
    <small id={hintId} className={revealHint && checked ? "transfer-hint" : "sr-only"}>{hint}</small>
  </div>;
}
