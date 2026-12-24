import { useEffect, useRef } from "react";
import type { ChartTooltipProps } from "@shared/usage/OverviewChart";
import { useIntervalTooltip } from "@shared/usage/useIntervalTooltip";
import { hasTooltipKeyboardFocus } from "@shared/ui/observeHintDismissal";

function placeTooltip(plot: HTMLElement | null, selected: DOMRect, tooltip: HTMLElement | null) {
  if (!plot || !tooltip) return;
  const rect = plot.getBoundingClientRect();
  const anchor = selected.left + selected.width / 2;
  // Tiny plots can borrow the space above the axes rather than breaking words.
  const bounds = tooltip.offsetWidth > rect.width
    ? plot.closest(".overview-chart-body")?.getBoundingClientRect() ?? rect : rect;
  const left = Math.max(bounds.left, Math.min(bounds.right - tooltip.offsetWidth, anchor - tooltip.offsetWidth / 2));
  tooltip.style.left = `${left - rect.left}px`;
  tooltip.style.setProperty("--tooltip-arrow-x", `${Math.max(6, Math.min(tooltip.clientWidth - 6, anchor - left - tooltip.clientLeft))}px`);
  const content = plot.closest(".relay-content")?.getBoundingClientRect();
  const header = plot.closest(".relay-page")?.querySelector(".relay-page-header")?.getBoundingClientRect();
  const above = rect.top - Math.max(0, content?.top ?? 0, header?.bottom ?? 0);
  const below = Math.min(window.innerHeight, content?.bottom ?? window.innerHeight) - rect.bottom;
  tooltip.dataset["placement"] = above < tooltip.offsetHeight + 8 && below > above ? "bottom" : "top";
}

export function OverviewTooltip({ trigger, interval, setActive, id, children }: ChartTooltipProps) {
  const tooltip = useRef<HTMLDivElement>(null);
  useIntervalTooltip(trigger, interval, setActive, bounds => placeTooltip(trigger.current, bounds, tooltip.current),
    event => event.type === "resize" || hasTooltipKeyboardFocus(trigger.current));
  useEffect(() => {
    const onOutsidePress = (event: PointerEvent) => {
      if (!(event.target instanceof Node) || !trigger.current?.contains(event.target)) setActive(null);
    };
    document.addEventListener("pointerdown", onOutsidePress, true);
    return () => document.removeEventListener("pointerdown", onOutsidePress, true);
  }, [trigger, setActive]);
  return <div ref={tooltip} className="relay-tooltip overview-interval-tooltip" id={id} role="tooltip"
    aria-live="polite" aria-atomic="true">{children}</div>;
}
