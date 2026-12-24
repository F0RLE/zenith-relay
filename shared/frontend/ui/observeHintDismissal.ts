export function hasTooltipKeyboardFocus(anchor: HTMLElement | null) {
  return Boolean(anchor?.contains(document.activeElement) && document.activeElement?.matches(":focus-visible"));
}

/** Tab can scroll its target into view after focusin. Follow the focused
 * trigger, but dismiss on a wheel gesture even when nothing scrolls. */
export function observeHintDismissal(hide: () => void, trigger: { readonly current: HTMLElement | null },
  reposition: (anchor: HTMLElement) => void) {
  const onScroll = (event: Event) => {
    const anchor = trigger.current;
    if (!anchor) return;
    if (!hasTooltipKeyboardFocus(anchor)) return hide();
    const rect = anchor.getBoundingClientRect();
    const container = event.target instanceof Element && event.target.contains(anchor)
      ? event.target.getBoundingClientRect() : null;
    if (rect.bottom <= Math.max(0, container?.top ?? 0)
      || rect.top >= Math.min(window.innerHeight, container?.bottom ?? window.innerHeight)
      || rect.right <= Math.max(0, container?.left ?? 0)
      || rect.left >= Math.min(window.innerWidth, container?.right ?? window.innerWidth)) return hide();
    reposition(anchor);
  };
  window.addEventListener("wheel", hide, { capture: true, passive: true });
  window.addEventListener("scroll", onScroll, true);
  window.addEventListener("resize", hide);
  window.addEventListener("blur", hide);
  return () => {
    window.removeEventListener("wheel", hide, true);
    window.removeEventListener("scroll", onScroll, true);
    window.removeEventListener("resize", hide);
    window.removeEventListener("blur", hide);
  };
}
