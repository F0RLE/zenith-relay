export function placeAnchoredPanel(
  panel: HTMLElement,
  anchor: DOMRectReadOnly,
  { edge, gap, clampBottom = false, align = "end", preferAbove = false }: {
    edge: number; gap: number; clampBottom?: boolean; align?: "center" | "end"; preferAbove?: boolean;
  },
) {
  const below = innerHeight - anchor.bottom - edge - gap;
  const above = anchor.top - edge - gap;
  // Keep the same cap when async content grows and flips the popover.
  // Resizing the observed panel inside its own callback triggers a layout loop.
  panel.style.maxHeight = `${Math.max(0, above, below)}px`;
  const { width, height } = panel.getBoundingClientRect();
  const down = preferAbove && above >= height ? false : below >= height || below >= above;
  const top = down ? anchor.bottom + gap : anchor.top - height - gap;
  const left = align === "center" ? anchor.left + (anchor.width - width) / 2 : anchor.right - width;
  panel.style.left = `${Math.max(edge, Math.min(left, document.documentElement.clientWidth - width - edge))}px`;
  panel.style.top = `${Math.max(edge, clampBottom ? Math.min(top, innerHeight - height - edge) : top)}px`;
}
