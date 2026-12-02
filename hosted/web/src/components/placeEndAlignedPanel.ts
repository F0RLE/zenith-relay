export function placeEndAlignedPanel(
  panel: HTMLElement,
  anchor: DOMRectReadOnly,
  { edge, gap, clampBottom = false }: { edge: number; gap: number; clampBottom?: boolean },
) {
  const below = innerHeight - anchor.bottom - edge - gap;
  const above = anchor.top - edge - gap;
  const down = below >= panel.scrollHeight || below >= above;
  panel.style.maxHeight = `${Math.max(0, down ? below : above)}px`;
  const { width, height } = panel.getBoundingClientRect();
  const top = down ? anchor.bottom + gap : anchor.top - height - gap;
  panel.style.left = `${Math.max(edge, Math.min(anchor.right - width, innerWidth - width - edge))}px`;
  panel.style.top = `${Math.max(edge, clampBottom ? Math.min(top, innerHeight - height - edge) : top)}px`;
}
