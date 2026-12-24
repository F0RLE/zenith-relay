import { useRef, useState, type KeyboardEvent, type PointerEvent } from "react";

export function useChartCursor(count: number, lastMeasured: number, open?: (index: number) => void) {
  const [cursor, setActive] = useState<number | null>(null);
  const touch = useRef<{ index: number; repeat: boolean } | null>(null);
  const active = cursor !== null && cursor < count ? cursor : null;
  function indexAt(event: PointerEvent<HTMLDivElement> | React.MouseEvent<HTMLDivElement>) {
    const rect = event.currentTarget.getBoundingClientRect();
    return Math.max(0, Math.min(count - 1, Math.floor((event.clientX - rect.left) / rect.width * count)));
  }
  function press(event: PointerEvent<HTMLDivElement>) {
    const index = indexAt(event);
    // Capture intent before focus and the compatibility click move the cursor.
    touch.current = event.pointerType === "touch"
      ? { index, repeat: active === index && touch.current?.index === index }
      : null;
    setActive(index);
  }
  function navigate(event: KeyboardEvent<HTMLDivElement>) {
    const current = active ?? lastMeasured;
    if (event.key === "Escape") { setActive(null); event.stopPropagation(); return; }
    if (event.key === "Enter" && open) {
      event.preventDefault();
      open(current);
      return;
    }
    if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
    event.preventDefault();
    setActive(event.key === "Home" ? 0 : event.key === "End" ? count - 1
      : Math.max(0, Math.min(count - 1, current + (event.key === "ArrowRight" ? 1 : -1))));
  }
  return {
    active, setActive,
    events: {
      onPointerMove: (event: PointerEvent<HTMLDivElement>) => setActive(indexAt(event)),
      onPointerDown: press,
      onClick: open ? (event: React.MouseEvent<HTMLDivElement>) => {
        const index = indexAt(event);
        const tap = touch.current;
        if (!tap || (tap.repeat && tap.index === index && active === index)) open(index);
      } : undefined,
      onPointerLeave(event: PointerEvent<HTMLDivElement>) {
        if (event.pointerType !== "touch") setActive(null);
      },
      onPointerCancel: () => { touch.current = null; setActive(null); },
      onFocus: () => setActive(current => current ?? lastMeasured),
      onBlur: () => { touch.current = null; setActive(null); },
      onKeyDown: navigate,
    },
  };
}
