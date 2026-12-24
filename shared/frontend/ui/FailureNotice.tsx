import type { ReactNode } from "react";

/** Field hints stay next to their input. Failed tasks get one explanation and recovery action. */
export function FailureNotice({ title, titleId, icon, message, children, details, warning, className = "" }: {
  title?: string | undefined;
  titleId?: string;
  icon?: ReactNode;
  message: ReactNode;
  children?: ReactNode;
  details?: ReactNode;
  warning?: boolean | undefined;
  className?: string;
}) {
  return <div className={`relay-problem ${className}`} data-warning={warning || undefined}>
    <div className="relay-problem-copy" role={warning ? "status" : "alert"}>
      {icon ?? <svg viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" aria-hidden="true">
        <path d="M10 5.5v5m0 3.6v-.2" />
      </svg>}
      {title && <h3 id={titleId}>{title}</h3>}
      <div>{message}</div>
    </div>
    {children && <div className="relay-problem-actions">{children}</div>}
    {details}
  </div>;
}

export function FailureDetails({ label, fields }: {
  label: string;
  fields: [string, ReactNode][];
}) {
  return <details className="relay-problem-details">
    <summary>{label}</summary>
    <dl>{fields.map(([key, value]) => value != null && <div key={key}>
      <dt>{key}</dt>
      <dd dir="auto">{value}</dd>
    </div>)}</dl>
  </details>;
}
