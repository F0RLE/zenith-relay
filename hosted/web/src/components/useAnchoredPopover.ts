import { useId, useLayoutEffect, useRef, useState, type ToggleEvent } from "react";
import { observeOverlayPosition } from "../../../../shared/frontend/observeOverlayPosition";

type PlacePopover = (panel: HTMLDivElement, anchor: DOMRect) => void;

export function useAnchoredPopover(place: PlacePopover, focusOnOpen?: string) {
  const id = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);

  useLayoutEffect(() => {
    const button = trigger.current, box = panel.current;
    if (!open || !button || !box) return;
    const update = () => {
      if (!box.matches(":popover-open")) return;
      const anchor = button.getBoundingClientRect();
      if (!anchor.width || anchor.bottom <= 0 || anchor.top >= innerHeight) box.hidePopover();
      else place(box, anchor);
    };
    update();
    if (focusOnOpen) box.querySelector<HTMLElement>(focusOnOpen)?.focus({ preventScroll: true });
    return observeOverlayPosition(update, button, box);
  }, [open, place, focusOnOpen]);

  return {
    triggerProps: { ref: trigger, popoverTarget: id, "aria-expanded": open, "aria-controls": id },
    panelProps: {
      ref: panel, id, popover: "auto" as const,
      onBeforeToggle(event: ToggleEvent<HTMLDivElement>) {
        if (event.newState === "closed") delete event.currentTarget.dataset.positioned;
      },
      onToggle(event: ToggleEvent<HTMLDivElement>) {
        setOpen(event.newState === "open");
      },
    },
  };
}
