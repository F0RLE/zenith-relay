import { useLayoutEffect, useRef, type PointerEvent, type RefObject } from "react";

const offset = "--sidebar-drag-offset";
const snapThreshold = 36;
const clickSlop = 6;

export function SidebarGrip({ shell, sidebarId, label, expanded, onToggle }: {
  shell: RefObject<HTMLDivElement | null>;
  sidebarId: string;
  label: string;
  expanded: boolean;
  onToggle: () => void;
}) {
  const gesture = useRef<{
    pointer: globalThis.PointerEvent; direction: number; shell: HTMLDivElement;
  } | null>(null);
  const ignoreClick = useRef(false);
  useLayoutEffect(() => () => cancel(), [expanded]);

  function begin(event: PointerEvent<HTMLButtonElement>) {
    if (event.button !== 0 || !event.isPrimary || !shell.current || gesture.current) return;
    ignoreClick.current = false;
    const direction = getComputedStyle(shell.current).direction === "rtl" ? -1 : 1;
    gesture.current = { pointer: event.nativeEvent, direction, shell: shell.current };
    event.currentTarget.setPointerCapture(event.pointerId);
  }

  function cancel(event?: PointerEvent<HTMLButtonElement>) {
    const start = gesture.current;
    if (!start || (event && start.pointer.pointerId !== event.pointerId)) return;
    gesture.current = null;
    start.shell.style.removeProperty(offset);
    ignoreClick.current = true;
  }

  function track(event: PointerEvent<HTMLButtonElement>) {
    const start = gesture.current;
    if (!start || start.pointer.pointerId !== event.pointerId) return;
    const dx = event.clientX - start.pointer.clientX, dy = event.clientY - start.pointer.clientY;
    const moved = ignoreClick.current || Math.hypot(dx, dy) > clickSlop;
    const shift = moved && Math.abs(dx) > Math.abs(dy) ? dx * start.direction : 0;
    if (event.type === "pointerup") {
      cancel();
      if (expanded ? shift <= -snapThreshold : shift >= snapThreshold) onToggle();
    } else {
      start.shell.style.setProperty(offset, `${shift}px`);
    }
    ignoreClick.current = moved;
  }

  return <button type="button" className="sidebar-grip"
    aria-label={label} aria-controls={sidebarId} aria-expanded={expanded}
    onPointerDown={begin} onPointerMove={track} onPointerUp={track}
    onPointerCancel={cancel} onLostPointerCapture={cancel}
    onKeyDown={event => {
      const pointer = gesture.current?.pointer.pointerId;
      if (event.key !== "Escape" || pointer === undefined) return;
      event.preventDefault();
      cancel();
      if (event.currentTarget.hasPointerCapture(pointer)) event.currentTarget.releasePointerCapture(pointer);
      // Escape would turn the cancelled pointer gesture into persistent keyboard focus.
      event.currentTarget.blur();
    }}
    onClick={event => {
      // A captured pointer can dispatch a click even after a drag.
      if (!ignoreClick.current || event.detail === 0) onToggle();
      ignoreClick.current = false;
    }}
  />;
}
