export function QuotaLimitCaption({ resetLabel, resetDescription, capLabel, description, limited, reached, hasReset }: {
  resetLabel: string;
  resetDescription: string;
  capLabel: string;
  description: string;
  limited: boolean;
  reached: boolean;
  hasReset: boolean;
}) {
  return <small className="quota-limit-caption" aria-hidden="true" data-limited={limited || undefined}
    data-has-reset={hasReset || undefined} data-relay-tooltip={limited ? `${description} · ${resetDescription}` : undefined}>
    <span className="quota-reset-label">{resetLabel}</span>
    <span className="quota-cap-label" data-reached={reached || undefined}>{capLabel}</span>
  </small>;
}
