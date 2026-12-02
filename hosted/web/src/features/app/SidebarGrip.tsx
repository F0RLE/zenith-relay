import { useLayoutEffect, useRef, type PointerEvent, type RefObject } from "react";
import { useLocale } from "../../i18n/LocaleProvider";

const offset = "--hosted-sidebar-drag-offset";
const snapThreshold = 36;
const clickSlop = 6;

export function SidebarGrip({ shell, expanded, onToggle }: {
  shell: RefObject<HTMLDivElement | null>;
  expanded: boolean;
  onToggle: () => void;
}) {
  const { t } = useLocale();
  const gesture = useRef<{ pointer: number; x: number; y: number; moved: boolean; shell: HTMLDivElement } | null>(null);
  const ignoreClick = useRef(false);
  useLayoutEffect(() => () => { gesture.current?.shell.style.removeProperty(offset); }, []);

  function begin(event: PointerEvent<HTMLButtonElement>) {
    if (event.button !== 0 || !event.isPrimary || !shell.current || gesture.current) return;
    ignoreClick.current = false;
    gesture.current = { pointer: event.pointerId, x: event.clientX, y: event.clientY, moved: false, shell: shell.current };
    event.currentTarget.setPointerCapture(event.pointerId);
  }

  function move(event: PointerEvent<HTMLButtonElement>) {
    const start = gesture.current;
    if (!start || start.pointer !== event.pointerId) return;
    const dx = event.clientX - start.x, dy = event.clientY - start.y;
    start.moved ||= Math.hypot(dx, dy) > clickSlop;
    const shift = start.moved && Math.abs(dx) > Math.abs(dy) ? dx : 0;
    start.shell.style.setProperty(offset, `${shift}px`);
  }

  function finish(pointer: number) {
    const start = gesture.current;
    if (!start || start.pointer !== pointer) return;
    gesture.current = null;
    start.shell.style.removeProperty(offset);
    ignoreClick.current = true;
    return start;
  }

  function commit(event: PointerEvent<HTMLButtonElement>) {
    const start = finish(event.pointerId);
    if (!start) return;
    const dx = event.clientX - start.x, dy = event.clientY - start.y;
    ignoreClick.current = start.moved || Math.hypot(dx, dy) > clickSlop;
    if (Math.abs(dx) > Math.abs(dy) && (expanded ? dx <= -snapThreshold : dx >= snapThreshold)) onToggle();
  }

  return <button type="button" className="hosted-sidebar-grip"
    aria-label={t(expanded ? "shell.collapseMenu" : "shell.expandMenu")}
    aria-controls="hosted-sidebar" aria-expanded={expanded}
    onPointerDown={begin} onPointerMove={move} onPointerUp={commit}
    onPointerCancel={event => { finish(event.pointerId); }}
    onLostPointerCapture={event => { finish(event.pointerId); }}
    onKeyDown={event => {
      const pointer = gesture.current?.pointer;
      if (event.key !== "Escape" || pointer === undefined) return;
      event.preventDefault();
      finish(pointer);
      if (event.currentTarget.hasPointerCapture(pointer)) event.currentTarget.releasePointerCapture(pointer);
    }}
    onClick={event => {
      // A captured pointer can dispatch a click even after a drag.
      if (!ignoreClick.current || event.detail === 0) onToggle();
      ignoreClick.current = false;
    }}
  />;
}
