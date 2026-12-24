import { useId, type ReactNode } from "react";
import "./account-transfer-option.css";

export function TransferOption({ label, hint, checked, onChange, disabled, revealHint = false, asSwitch, children }: {
  label: string; hint: string; checked: boolean; onChange: (checked: boolean) => void; disabled: boolean; revealHint?: boolean;
  asSwitch?: boolean; children?: ReactNode;
}) {
  const hintId = useId();
  const showHint = revealHint && checked;
  return <div className="transfer-option">
    <label data-relay-tooltip={showHint || (asSwitch && checked) ? undefined : hint}>
      <input type="checkbox" className={asSwitch ? "relay-switch" : undefined} checked={checked} disabled={disabled} aria-describedby={hintId}
        onChange={event => onChange(event.currentTarget.checked)} />
      <span>{label}</span>
    </label>
    <div className="transfer-reveal" hidden={!showHint}>
      <small id={hintId} className="transfer-option-hint">{hint}</small>
      {children}
    </div>
  </div>;
}
