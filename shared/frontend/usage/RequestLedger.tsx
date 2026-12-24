import type { ReactNode } from "react";

type LedgerProps = {
  caption: string;
  category: string;
  quantity: string;
  cost?: string;
  total: { label: string; count: string };
  input: number | bigint | null;
  output: number | bigint | null;
  count: number | bigint | null;
  children: ReactNode;
};

export function RequestLedger({ caption, category, quantity, cost, total, input, output, count, children }: LedgerProps) {
  // Never infer a split from rounded labels or incomplete counters.
  const balanced = input != null && output != null && count != null && count > 0
    && input >= 0 && output >= 0 && (typeof count === "bigint"
      ? typeof input === "bigint" && typeof output === "bigint" && input + output === count
      : typeof input === "number" && typeof output === "number" && input + output === count);
  return <div className="request-token-details">
    <div className="request-token-summary">{total.label}<strong className="request-token-total">{total.count}</strong></div>
    {balanced && <svg className="request-token-split" aria-hidden="true" width="100%" height="5">
      <rect width="100%" height="5" fill="var(--relay-accent)" />
      <rect width={`${Number(input) / Number(count) * 100}%`} height="5" fill="var(--relay-info)" />
    </svg>}
    <table className="request-ledger">
      <caption className="sr-only">{caption}</caption>
      <thead><tr>
        <th scope="col"><span className="sr-only">{category}</span></th>
        <th scope="col"><span className="sr-only">{quantity}</span></th>
        {cost && <th scope="col"><span className="sr-only">{cost}</span></th>}
      </tr></thead>
      {children}
    </table>
  </div>;
}

export function RequestTokenLine({ label, count, group, cost, hint, included }: {
  label: string; count: string; group?: boolean; cost?: string; hint?: string; included?: boolean;
}) {
  return <tr className={group ? "request-details-token-group-heading" : "request-details-token-child"}>
    <th scope="row">{label}</th>
    <td className="request-token-count">{count}</td>
    {cost !== undefined && <td className={`request-token-cost${included ? " request-token-included" : ""}`} data-relay-tooltip={hint}>
      {included ? <span className="sr-only">{cost}</span> : cost}
    </td>}
  </tr>;
}
