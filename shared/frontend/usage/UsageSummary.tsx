import type { ReactNode } from "react";

type Metric = { label: string; value: ReactNode; title?: string | undefined };

export function UsageMetric({ label, value, title, icon, detail, className }: Metric & {
  icon?: ReactNode; detail?: ReactNode; className?: string;
}) {
  return <div className={`usage-metric${className ? ` ${className}` : ""}`} data-relay-tooltip={title}
    tabIndex={title ? 0 : undefined}>
    {icon}
    <div className="usage-metric-copy">
      <span>{label}</span><strong>{value}</strong>{detail && <small>{detail}</small>}
    </div>
  </div>;
}

/** Clients own accounting and formatting; the order and layout are common. */
export function UsageSummaryPanel({ label, requests, success, totalTokens, cost, tokens, primarySpeed, secondarySpeed, loading }: {
  label: string; requests: Metric; success: Metric; totalTokens: Metric; cost: Metric;
  tokens: readonly Pick<Metric, "label" | "value">[];
  primarySpeed: Metric; secondarySpeed: Metric; loading?: boolean;
}) {
  return <section className="usage-overview" aria-label={label} aria-hidden={loading || undefined}>
    <div className="usage-metrics">
      <UsageMetric {...requests} />
      <UsageMetric {...success} className="usage-success-metric" />
      <UsageMetric {...totalTokens} className="usage-token-metric" />
      <UsageMetric {...cost} />
    </div>
    <div className="usage-overview-details">
      <dl className="usage-token-totals">{tokens.map(token =>
        <div key={token.label}><dt>{token.label}</dt><dd>{token.value}</dd></div>)}</dl>
      <div className="usage-secondary-metrics">
        <UsageMetric {...primarySpeed} />
        <UsageMetric {...secondarySpeed} />
      </div>
    </div>
  </section>;
}
