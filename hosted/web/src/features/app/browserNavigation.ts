export function isPlainNavigationClick(event: Pick<MouseEvent, "defaultPrevented" | "button" | "ctrlKey" | "metaKey" | "shiftKey" | "altKey">) {
  return !event.defaultPrevented && event.button === 0 && !event.ctrlKey && !event.metaKey && !event.shiftKey && !event.altKey;
}

export function observeLocationTraversal(restore: () => void) {
  window.addEventListener("popstate", restore);
  window.addEventListener("hashchange", restore);
  return () => {
    window.removeEventListener("popstate", restore);
    window.removeEventListener("hashchange", restore);
  };
}
