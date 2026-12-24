import { useState, type ReactNode } from "react";
import { Braces, ChevronDown, Clock3 } from "../ui/Icons";

type ReceiptProps = {
  model: string;
  status: ReactNode;
  amount?: { kind: "charge" | "hold" | "estimate"; label: string; value: ReactNode } | undefined;
  source: { icon: ReactNode; label: string; value: string; hint?: string };
  started?: { label: string; iso: string; value: string } | undefined;
  notice?: ReactNode;
  metricsLabel: string;
  metrics: ReactNode;
  usage: ReactNode;
  technical: ReactNode;
};

/** Both clients own their dialog, actions and data. Only the receipt is shared. */
export function RequestReceipt({ model, status, amount, source, started, notice, metricsLabel, metrics, usage, technical }: ReceiptProps) {
  return <div className="request-receipt">
    {notice}
    <header className="request-details-header">
      <div className="request-details-identity">
        <div className="request-details-model"><h3>{model}</h3>{status}</div>
        <dl className="request-details-subtitle">
          <div><dt>{source.icon}<span className="sr-only">{source.label}</span></dt>
            <dd data-relay-tooltip={source.hint} tabIndex={source.hint ? 0 : undefined}>{source.value}</dd></div>
          {started && <div><dt><Clock3 /><span className="sr-only">{started.label}</span></dt>
            <dd><time dateTime={started.iso}>{started.value}</time></dd></div>}
        </dl>
      </div>
      {amount && <dl className="request-amount" data-kind={amount.kind}>
        <dt>{amount.label}</dt>
        <dd data-testid={amount.kind === "charge" ? "request-charge-total" : undefined}>{amount.value}</dd>
      </dl>}
    </header>
    <div className="request-breakdown">
      {usage}
      <dl className="request-details-metrics" aria-label={metricsLabel}>{metrics}</dl>
    </div>
    {technical}
  </div>;
}

export function RequestMetric({ label, value }: { label: string; value: ReactNode }) {
  return <div className="request-details-metric"><dt>{label}</dt><dd>{value}</dd></div>;
}

export function RequestDisclosure({ title, children }: {
  title: string; children: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  return <details className="request-technical-details" onToggle={event => setOpen(event.currentTarget.open)}>
    <summary>
      <span className="request-disclosure-icon"><Braces /></span>
      <span className="request-disclosure-title">{title}</span>
      <ChevronDown className="request-disclosure-chevron" />
    </summary>
    {open && <div className="request-technical-body">{children}</div>}
  </details>;
}

export function RequestFields({ title, children, className = "" }: {
  title?: string; children: ReactNode; className?: string;
}) {
  return <div className="request-field-group">
    {title && <h4>{title}</h4>}
    <dl className={`request-details-list ${className}`.trim()} aria-label={title}>{children}</dl>
  </div>;
}

export function RequestField({ label, children, copy }: { label: string; children: ReactNode; copy?: ReactNode }) {
  return <div className={copy ? "request-id" : undefined}><dt>{label}</dt>
    <dd>{copy ? <><code>{children}</code>{copy}</> : children}</dd>
  </div>;
}
