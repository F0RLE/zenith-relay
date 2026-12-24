/** Opening with an arrow keeps the selection; subsequent arrows wrap. */
export function nextOptionIndex(key: string, index: number, count: number, open = true) {
  if (!count) return -1;
  if (key === "Home") return 0;
  if (key === "End") return count - 1;
  if (key !== "ArrowDown" && key !== "ArrowUp") return -1;
  return open ? (index + (key === "ArrowDown" ? 1 : -1) + count) % count : index;
}

/** Both menus stay inside the viewport; Desktop also reserves its title bar. */
export function optionMenuLayout(anchor: DOMRectReadOnly, topInset = 0) {
  const margin = 8;
  const gap = 6;
  const contentTop = topInset + margin;
  const belowTop = anchor.bottom + gap;
  const below = Math.max(0, window.innerHeight - margin - belowTop);
  const above = Math.max(0, anchor.top - gap - contentTop);
  const maxWidth = Math.max(0, window.innerWidth - 2 * margin);
  const minWidth = Math.min(anchor.width, maxWidth);
  return {
    margin, gap, contentTop, belowTop, below, above, minWidth, maxWidth,
    opensBelow: (height: number, placement: "auto" | "below") => placement === "below" || height <= below || below >= above,
    left(width: number, align: "start" | "center" | "end" = "start", rtl = false) {
      const preferred = align === "center" ? anchor.left + (anchor.width - width) / 2
        : (align === "end") !== rtl ? anchor.right - width : anchor.left;
      return Math.max(margin, Math.min(preferred, window.innerWidth - width - margin));
    },
  };
}
