export function trackPointerFocus() {
  const root = document.documentElement;
  const pointerDown = () => root.setAttribute("data-pointer-focus", "");
  const keyboardNavigation = (event: KeyboardEvent) => {
    if (event.isComposing || event.ctrlKey || event.altKey || event.metaKey || event.key === "Shift") return;
    const target = event.target;
    const editing = target instanceof HTMLElement && (
      target.isContentEditable || target.matches("input:read-write, input[readonly], textarea")
    );
    if (event.key === "Tab" || !editing) root.removeAttribute("data-pointer-focus");
  };
  document.addEventListener("pointerdown", pointerDown, true);
  document.addEventListener("keydown", keyboardNavigation, true);
  return () => {
    document.removeEventListener("pointerdown", pointerDown, true);
    document.removeEventListener("keydown", keyboardNavigation, true);
    root.removeAttribute("data-pointer-focus");
  };
}

let suppressedTooltipFocus = 0;

export function isTooltipFocusSuppressed() {
  return suppressedTooltipFocus > 0;
}

export function hasTooltipKeyboardFocus(anchor: HTMLElement | null) {
  return Boolean(anchor?.contains(document.activeElement) && document.activeElement?.matches(":focus-visible"));
}

/** Restore keyboard focus while suppressing tooltip activation. */
export function focusWithoutTooltip(element: HTMLElement) {
  suppressedTooltipFocus += 1;
  try {
    element.focus({ preventScroll: true });
  } finally {
    suppressedTooltipFocus -= 1;
  }
}
