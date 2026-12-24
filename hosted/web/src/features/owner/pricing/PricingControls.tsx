import type { ComponentProps, ReactNode } from "react";
import "./pricing-controls.css";

export function PricePercent({ hint, ...props }: ComponentProps<"input"> & { hint?: string }) {
  return <span className="price-percent" data-relay-tooltip={hint}>
    <input autoComplete="off" inputMode="decimal" {...props} />
    <span aria-hidden="true">%</span>
  </span>;
}

export function PriceThreshold({ label, value, max, onChange, children }: {
  label: string; value: string; max: number; onChange: (value: string) => void; children: ReactNode;
}) {
  return <div className="price-threshold">
    <label>{label}
      <input type="number" inputMode="numeric" min={1} max={max} value={value}
        onChange={event => onChange(event.currentTarget.value)} />
    </label>
    <input type="range" min={1} max={max} value={Math.max(1, Math.min(max, Number(value) || 1))}
      aria-label={label} onChange={event => onChange(event.currentTarget.value)} />
    {children}
  </div>;
}
