import { useEffect, useLayoutEffect, useRef, type ComponentProps, type RefObject } from "react";
import { HostedTooltipBubble, openHostedTooltip, placeHostedTooltip } from "./HostedTooltipBubble";
import { observeOutsideInteraction } from "./observeOutsideInteraction";

type Props = Pick<ComponentProps<"div">, "children" | "className" | "id" | "onPointerEnter" | "onPointerLeave"> & {
  trigger: RefObject<HTMLElement | null>;
  interval: RefObject<HTMLElement | null>;
  setActive: (value: number | null) => void;
};

export function HostedIntervalTooltip({ trigger, interval, setActive, ...props }: Props) {
  const panel = useRef<HTMLDivElement>(null);
  const positioned = useRef<{ anchor: DOMRectReadOnly; width: number; height: number } | null>(null);
  useLayoutEffect(() => {
    const bubble = panel.current, slot = interval.current;
    if (!bubble || !slot) return;
    const bounds = trigger.current?.closest(".relay-content")?.getBoundingClientRect();
    const rect = slot.getBoundingClientRect();
    const top = Math.max(0, bounds?.top ?? 0, rect.top);
    const bottom = Math.min(innerHeight, bounds?.bottom ?? innerHeight, rect.bottom);
    if (bottom <= top) { setActive(null); return; }
    positioned.current = { anchor: rect, width: innerWidth, height: innerHeight };
    openHostedTooltip(bubble);
    placeHostedTooltip(bubble, { left: rect.left, width: rect.width, top, height: bottom - top }, "top");
  });

  useEffect(() => {
    const close = () => setActive(null);
    const closeIfMoved = () => {
      // Scroll and resize events may arrive after positioning at the new geometry.
      const previous = positioned.current;
      const rect = interval.current?.getBoundingClientRect();
      if (!previous || !rect || innerWidth !== previous.width || innerHeight !== previous.height ||
        rect.top !== previous.anchor.top || rect.left !== previous.anchor.left ||
        rect.width !== previous.anchor.width || rect.height !== previous.anchor.height) close();
    };
    const key = (event: KeyboardEvent) => { if (event.key === "Escape") close(); };
    window.addEventListener("resize", closeIfMoved);
    window.addEventListener("scroll", closeIfMoved, true);
    const stopDismissal = observeOutsideInteraction(close, [trigger, panel], { capture: true });
    document.addEventListener("keydown", key);
    return () => {
      window.removeEventListener("resize", closeIfMoved);
      window.removeEventListener("scroll", closeIfMoved, true);
      stopDismissal();
      document.removeEventListener("keydown", key);
    };
  }, [interval, setActive, trigger]);

  return <HostedTooltipBubble {...props} ref={panel} detail aria-live="polite" aria-atomic="true" />;
}
