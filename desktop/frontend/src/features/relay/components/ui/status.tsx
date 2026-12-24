import type { ReactNode } from "react";
import { CircleCheck, CircleAlert, CirclePause, Cloud, Info } from "@shared/ui/Icons";
import type { ConnectionStatusTone } from "@shared/connections/connectionStatus";
import { useTooltip } from "./tooltip";

export function StatusIcon({ status, label, className = "", children, showTooltip = true }: { status: ConnectionStatusTone; label: string; className?: string; children?: ReactNode; showTooltip?: boolean }) {
  const tooltip = useTooltip<HTMLSpanElement>(label);
  return <>
    <span
      ref={tooltip.anchorRef}
      className={`relay-status-icon ${className}`.trim()}
      data-status={status}
      role="img"
      tabIndex={0}
      aria-label={label}
      aria-describedby={showTooltip ? tooltip.describedBy : undefined}
      onMouseEnter={showTooltip ? tooltip.show : undefined}
      onMouseLeave={showTooltip ? tooltip.hideAfterHover : undefined}
      onFocus={showTooltip ? tooltip.showAfterFocus : undefined}
      onBlur={showTooltip ? tooltip.hide : undefined}
      onPointerDown={showTooltip ? tooltip.pointerStart : undefined}
    >
      {children ?? <StatusBadge status={status} label="" />}
    </span>
    {showTooltip ? tooltip.tooltip : null}
  </>;
}


export function StatusBadge({ status, label }: { status: ConnectionStatusTone; label: string }) {
  const Icon = status === "ready" ? CircleCheck : status === "disabled" ? CirclePause
    : status === "info" ? Info : status === "saved" ? Cloud : CircleAlert;
  return <span className={`relay-status ${status}`}><Icon aria-hidden />{label}</span>;
}

