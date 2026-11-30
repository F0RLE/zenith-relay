import type { ComponentPropsWithRef } from "react";
import { positionTooltip, type TooltipPlacement } from "../../../../shared/frontend/tooltipPosition";
import "./hosted-tooltips.css";

export const tooltipHoverDelayMs = 550;

export function HostedTooltipBubble({ children, detail, className, popover = "manual", role = "tooltip", ...props }:
  ComponentPropsWithRef<"div"> & { detail?: boolean }) {
  return <div {...props} className={`relay-tooltip hosted-tooltip${className ? ` ${className}` : ""}`}
    data-detail={detail || undefined} popover={popover} role={role} data-instant="true">
    {detail ? <div className="hosted-tooltip-content">{children}</div> : children}
  </div>;
}

export function openHostedTooltip(panel: HTMLElement) {
  if (panel.showPopover && !panel.matches(":popover-open")) panel.showPopover();
}

export function placeHostedTooltip(panel: HTMLElement, anchor: Parameters<typeof positionTooltip>[0], preferred: TooltipPlacement) {
  const { left, top, placement, arrowLeft, arrowTop } = positionTooltip(anchor, panel.getBoundingClientRect(),
    { width: innerWidth, height: innerHeight }, preferred);
  panel.style.left = `${left}px`;
  panel.style.top = `${top}px`;
  panel.style.setProperty("--tooltip-arrow-x", `${arrowLeft}px`);
  panel.style.setProperty("--tooltip-arrow-y", `${arrowTop}px`);
  panel.dataset.placement = placement;
  panel.dataset.positioned = "true";
}
