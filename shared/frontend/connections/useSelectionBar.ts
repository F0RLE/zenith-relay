import { useLayoutEffect, useRef } from "react";
import "./selection-bar.css";

/** Stick the whole panel, letting its counters slide behind the workspace header. */
export function useSelectionBar(selecting: boolean) {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const row = ref.current;
    const panel = row?.parentElement;
    const pane = row?.closest<HTMLElement>(".relay-content");
    const header = row?.closest(".workspace-page-pane, .relay-page")?.querySelector<HTMLElement>(".relay-workspace-header");
    if (!selecting || !row || !panel || !pane || !header || row.closest("dialog, [role=dialog]")) return;
    const actions = row.querySelector<HTMLElement>(".connection-command-selection");
    const measure = () => {
      const style = getComputedStyle(header);
      const top = style.position === "sticky" ? header.offsetHeight + (parseFloat(style.top) || 0) : 0;
      const inset = (actions ?? row).getBoundingClientRect().top - panel.getBoundingClientRect().top
        - (actions ? parseFloat(getComputedStyle(row).paddingTop) : 0);
      panel.style.setProperty("--selection-top", `${top - inset}px`);
      pane.style.setProperty("--selection-padding", `${top + panel.offsetHeight - inset + 8}px`);
    };
    panel.setAttribute("data-selection-panel", "");
    measure();
    const observer = new ResizeObserver(measure);
    for (const element of [header, panel, row]) observer.observe(element);
    if (actions) observer.observe(actions);
    return () => {
      observer.disconnect();
      panel.removeAttribute("data-selection-panel");
      panel.style.removeProperty("--selection-top");
      pane.style.removeProperty("--selection-padding");
    };
  }, [selecting]);
  return ref;
}
