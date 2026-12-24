// The tab orientation drives both CSS layout and arrow-key navigation.
const inlineQuery = "(max-width: 680px)";

export function sourceSheetOrientation() {
  return window.matchMedia(inlineQuery).matches ? "horizontal" : "vertical";
}

export function observeSourceSheetLayout(notify: () => void) {
  const query = window.matchMedia(inlineQuery);
  query.addEventListener("change", notify);
  return () => query.removeEventListener("change", notify);
}
