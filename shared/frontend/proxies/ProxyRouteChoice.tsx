import type { ReactNode } from "react";

export function ProxyRouteChoice({ name, checked, disabled, icon, label, hint, onChange, initialFocus }: {
  name: string;
  checked: boolean;
  disabled?: boolean | undefined;
  icon: ReactNode;
  label: string;
  hint?: string | undefined;
  initialFocus?: boolean;
  onChange: () => void;
}) {
  return <label className="proxy-route-choice">
    <input type="radio" name={name} checked={checked} disabled={disabled} onChange={onChange}
      data-initial-focus={initialFocus && checked && !disabled || undefined} />
    {icon}
    <span><strong>{label}</strong>{hint ? <small>{hint}</small> : null}</span>
  </label>;
}
