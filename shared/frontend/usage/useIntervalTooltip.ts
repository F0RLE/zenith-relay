import { useLayoutEffect, type RefObject } from "react";

/** A queued scroll event can arrive after the tooltip was already placed at the new position. */
export function useIntervalTooltip(
  trigger: RefObject<HTMLElement | null>,
  interval: RefObject<HTMLElement | null>,
  setActive: (index: number | null) => void,
  place: (bounds: DOMRect) => void,
  keepVisible?: (event: Event) => boolean,
) {
  useLayoutEffect(() => {
    const plot = trigger.current, slot = interval.current;
    if (!plot || !slot) return;
    let anchor = slot.getBoundingClientRect(), width = innerWidth, height = innerHeight;
    place(anchor);
    // Moving within the same interval doesn't trigger another React render.
    let lastMove = -1;
    const moved = (event: PointerEvent) => { lastMove = event.timeStamp; };
    const onMove = (event: Event) => {
      const next = slot.getBoundingClientRect();
      if (innerWidth === width && innerHeight === height && anchor.top === next.top && anchor.left === next.left
        && anchor.width === next.width && anchor.height === next.height) return;
      if (event.timeStamp > lastMove && !keepVisible?.(event)) return setActive(null);
      width = innerWidth;
      height = innerHeight;
      anchor = next;
      place(anchor);
    };
    const onKey = (event: KeyboardEvent) => { if (event.key === "Escape") setActive(null); };
    plot.addEventListener("pointermove", moved);
    window.addEventListener("resize", onMove);
    window.addEventListener("scroll", onMove, true);
    document.addEventListener("keydown", onKey);
    return () => {
      plot.removeEventListener("pointermove", moved);
      window.removeEventListener("resize", onMove);
      window.removeEventListener("scroll", onMove, true);
      document.removeEventListener("keydown", onKey);
    };
  });
}
