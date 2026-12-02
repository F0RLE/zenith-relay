import { useLayoutEffect, useRef } from "react";
import { createPortal } from "react-dom";
import { moveActionMenuFocus } from "../../components/moveActionMenuFocus";
import { observeOutsideInteraction } from "../../components/observeOutsideInteraction";
import "../../components/resource-menu.css";

type FormatAction = {
  label: string; shortcut: string; keys: string; run: () => void; disabled?: boolean;
};

export function NoticeFormatMenu({ id, label, anchor, actions, onClose }: {
  id: string; label: string; anchor: { x: number; y: number; origin: HTMLElement };
  actions: FormatAction[]; onClose: () => void;
}) {
  const panel = useRef<HTMLDivElement>(null);

  useLayoutEffect(() => {
    const menu = panel.current!;
    const { width, height } = menu.getBoundingClientRect();
    menu.style.left = `${Math.max(8, Math.min(anchor.x, innerWidth - width - 8))}px`;
    menu.style.top = `${Math.max(8, Math.min(anchor.y, innerHeight - height - 8))}px`;
    menu.style.visibility = "visible";
    menu.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus({ preventScroll: true });
    const trigger = anchor.origin instanceof HTMLButtonElement ? anchor.origin : null;
    const moved = (event: Event) => {
      if (event.target instanceof Node && menu.contains(event.target)) return;
      anchor.origin.focus({ preventScroll: true });
      onClose();
    };
    const stopDismissal = observeOutsideInteraction(onClose, [menu, trigger], { capture: true });
    window.addEventListener("scroll", moved, true);
    window.addEventListener("resize", moved);
    return () => {
      stopDismissal();
      window.removeEventListener("scroll", moved, true);
      window.removeEventListener("resize", moved);
    };
  }, [anchor, onClose]);

  return createPortal(<div ref={panel} id={id} className="resource-menu owner-notice-menu"
    role="menu" aria-label={label} onBlur={event => {
      if (event.relatedTarget !== anchor.origin && !event.currentTarget.contains(event.relatedTarget as Node | null)) onClose();
    }} onKeyDown={event => {
      if (event.key === "Escape" || event.key === "Tab") {
        if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); }
        anchor.origin.focus({ preventScroll: true });
        onClose();
      } else moveActionMenuFocus(event);
    }}>
    {actions.map(({ label, shortcut, keys, run, disabled }) => <button key={keys} type="button" role="menuitem"
      aria-keyshortcuts={keys} tabIndex={-1} disabled={disabled} onClick={() => { onClose(); run(); }}>
      <span>{label}</span><kbd aria-hidden="true">{shortcut}</kbd>
    </button>)}
  </div>, anchor.origin.closest(".hosted-app") ?? document.body);
}
