import type { ReactNode } from "react";

export function OverviewMetrics({ items }: {
  items: { icon: ReactNode; label: string; value: string | number; hint?: string | undefined }[];
}) {
  return <div className="metric-band overview-metrics">
    {items.map(({ icon, label, value, hint }) => <div key={label} data-relay-tooltip={hint}
      tabIndex={hint ? 0 : undefined} aria-label={hint ? `${label}: ${value}. ${hint}` : undefined}>
      {icon}<span>{label}</span><strong>{value}</strong>
    </div>)}
  </div>;
}
