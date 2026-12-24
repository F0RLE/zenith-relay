import { useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { observeOverlayPosition } from "@shared/ui/observeOverlayPosition";
import { useLocale } from "../i18n/LocaleProvider";
import { MoreHorizontal } from "./Icons";
import { moveActionMenuFocus } from "./moveActionMenuFocus";
import { observeOutsideInteraction } from "./observeOutsideInteraction";
import { placeAnchoredPanel } from "./placeAnchoredPanel";
import "./resource-menu.css";

export type ResourceAction = {
  label: string; run: (trigger: HTMLButtonElement) => void; disabled?: boolean; danger?: boolean; dialog?: boolean; icon?: ReactNode;
};

export function ResourceMenu({ name, label: menuLabel, active = true, actions, icon, tooltip, triggerClass }: ({ name: string; label?: never } | { label: string; name?: never }) & {
  active?: boolean; actions: ResourceAction[]; icon?: ReactNode; tooltip?: string; triggerClass?: string;
}) {
  const { t } = useLocale();
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const id = useId();
  const label = menuLabel ?? t("connections.actionsFor", { name: name ?? "" });
  const available = actions.some(action => !action.disabled);
  function close(restore = false) {
    setOpen(false);
    if (restore) trigger.current?.focus({ preventScroll: true });
  }
  useEffect(() => { if (!active || !available) setOpen(false); }, [active, available]);
  useLayoutEffect(() => {
    if (!open) return;
    function place() {
      const anchor = trigger.current?.getBoundingClientRect(), menu = panel.current;
      if (!anchor || !menu || !anchor.width || anchor.bottom <= 0 || anchor.top >= innerHeight) { setOpen(false); return; }
      placeAnchoredPanel(menu, anchor, { edge: 8, gap: 6 });
      menu.style.visibility = "visible";
    }
    place();
    panel.current?.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus({ preventScroll: true });
    const stopDismissal = observeOutsideInteraction(close, [panel, trigger]);
    const stopTracking = observeOverlayPosition(place);
    return () => {
      stopDismissal();
      stopTracking();
    };
  }, [open]);
  return <>
    <button ref={trigger} className={triggerClass ?? "relay-icon-button resource-menu-trigger"} type="button" aria-label={label}
      data-relay-tooltip={tooltip}
      aria-haspopup="menu" aria-expanded={open} aria-controls={open ? id : undefined} aria-disabled={!available}
      onClick={() => { if (available) setOpen(current => !current); }}
      onKeyDown={event => { if (available && event.key === "ArrowDown") { event.preventDefault(); setOpen(true); } }}>
      {icon ?? <MoreHorizontal aria-hidden="true" />}
    </button>
    {open && createPortal(<div ref={panel} id={id} className="resource-menu" role="menu" aria-label={label}
      onPointerDown={event => { if ((event.target as HTMLElement).closest("button:disabled")) event.preventDefault(); }}
      onBlur={event => { if (!event.currentTarget.contains(event.relatedTarget as Node) && event.relatedTarget !== trigger.current) close(); }}
      onKeyDown={event => {
        if (event.key === "Tab") { close(true); return; }
        if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); close(true); return; }
        moveActionMenuFocus(event);
      }}>
      {actions.map(action => <button type="button" role="menuitem" tabIndex={-1} key={action.label} disabled={action.disabled}
        aria-haspopup={action.dialog ? "dialog" : undefined}
        data-danger={action.danger || undefined} className={action.icon ? "resource-menu-icon" : undefined} onClick={() => {
          close(true);
          if (trigger.current) action.run(trigger.current);
        }}>{action.icon}<span>{action.label}</span></button>)}
    </div>, trigger.current?.closest(".hosted-app") ?? document.body)}
  </>;
}
