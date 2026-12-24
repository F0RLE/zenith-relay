import type { ReactNode } from "react";
import { CircleAlert, CircleCheck } from "./Icons";

export function feedbackDuration(kind: "success" | "error") {
  return kind === "error" ? 60_000 : 4_000;
}

export function FeedbackStatus({ message, label, tooltip, onOpen, children }: {
  message: string;
  label: string;
  tooltip?: string;
  onOpen?: (() => void) | undefined;
  children?: ReactNode;
}) {
  const Icon = onOpen ? CircleAlert : CircleCheck;
  const copy = <>
    <Icon aria-hidden />
    <span className="global-feedback-message">{message}</span>
  </>;
  return <div className={`global-feedback ${onOpen ? "error" : "success"}`} role="status" aria-label={message}>
    {onOpen ? <button className="global-feedback-copy global-feedback-error-trigger" type="button"
      aria-label={label} aria-description={message} data-relay-tooltip={tooltip}
      aria-haspopup="dialog" onClick={onOpen}>
      {copy}{children}
    </button> : <div className="global-feedback-copy">{copy}</div>}
    {!onOpen && children}
  </div>;
}
