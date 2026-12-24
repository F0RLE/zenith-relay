/** Track viewport changes, including scroll in nested containers, while an overlay is open. */
export function observeOverlayPosition(update: () => void, ...elements: (Element | null | undefined)[]): () => void {
  const observer = elements.length ? new ResizeObserver(update) : undefined;
  for (const element of elements) {
    if (element) observer?.observe(element);
  }
  window.addEventListener("resize", update);
  window.addEventListener("scroll", update, true);
  return () => {
    observer?.disconnect();
    window.removeEventListener("resize", update);
    window.removeEventListener("scroll", update, true);
  };
}
