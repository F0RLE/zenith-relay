import { useEffect, useRef, type ComponentProps, type RefObject } from "react";
import { useIntervalTooltip } from "@shared/usage/useIntervalTooltip";
import { HostedTooltipBubble, openHostedTooltip, placeHostedTooltip } from "./HostedTooltipBubble";
import { observeOutsideInteraction } from "./observeOutsideInteraction";

type Props = Pick<ComponentProps<"div">, "children" | "className" | "id" | "onPointerEnter" | "onPointerLeave"> & {
  trigger: RefObject<HTMLElement | null>;
  interval: RefObject<HTMLElement | null>;
  setActive: (value: number | null) => void;
};

export function HostedIntervalTooltip({ trigger, interval, setActive, ...props }: Props) {
  const panel = useRef<HTMLDivElement>(null);
  useIntervalTooltip(trigger, interval, setActive, rect => {
    const bubble = panel.current;
    if (!bubble) return;
    const bounds = trigger.current?.closest(".relay-content")?.getBoundingClientRect();
    const top = Math.max(0, bounds?.top ?? 0, rect.top);
    const bottom = Math.min(innerHeight, bounds?.bottom ?? innerHeight, rect.bottom);
    if (bottom <= top) { setActive(null); return; }
    openHostedTooltip(bubble);
    placeHostedTooltip(bubble, { left: rect.left, width: rect.width, top, height: bottom - top }, "top");
  });

  useEffect(() => observeOutsideInteraction(() => setActive(null), [trigger, panel], { capture: true }), [setActive, trigger]);

  return <HostedTooltipBubble {...props} ref={panel} detail aria-live="polite" aria-atomic="true" />;
}
