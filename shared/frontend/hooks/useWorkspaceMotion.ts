import { useLayoutEffect, useRef, type RefObject } from "react";

/** Follow the committed page, never a pending navigation or a data refresh. */
export function useWorkspaceMotion(shell: RefObject<HTMLElement | null>, page: string | undefined) {
  const previous = useRef<{ page: string | undefined; link: Element | null }>(undefined);
  useLayoutEffect(() => {
    const root = shell.current;
    if (!root) return;
    const link = root.querySelector('.relay-sidebar [aria-current="page"]');
    const from = previous.current;
    previous.current = { page, link };
    if (!from || from.page === page || !page || document.hidden) return;

    const reduced = matchMedia("(prefers-reduced-motion: reduce)");
    if (reduced.matches || !root.animate) return;
    const tokens = getComputedStyle(root);
    const timing = {
      duration: parseFloat(tokens.getPropertyValue("--motion-arrive")),
      easing: tokens.getPropertyValue("--ease-arrive").trim(),
    };
    if (!(timing.duration > 0) || !timing.easing) return;
    // Never move a scroll pane, sticky heading, or pointer target. Only the
    // selected glyph travels, in the direction of the new row.
    const surface = root.querySelector(".relay-content .relay-page");
    const reveal = surface?.animate({ opacity: [0.68, 1] }, timing);
    let select: Animation | undefined;
    if (link && from.link?.isConnected && link !== from.link) {
      const down = from.link.compareDocumentPosition(link) & Node.DOCUMENT_POSITION_FOLLOWING;
      select = link.querySelector("svg")?.animate([
        { transform: `translateY(${down ? -5 : 5}px) scale(.84)` },
        { transform: "none" },
      ], timing);
    }
    const cancel = () => { select?.cancel(); reveal?.cancel(); };
    reduced.addEventListener("change", cancel, { once: true });
    return () => {
      reduced.removeEventListener("change", cancel);
      cancel();
    };
  }, [shell, page]);
}
