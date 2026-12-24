import { useEffect, useRef, useState } from "react";
import type { KeyboardEvent, PointerEvent } from "react";
import type { CatalogMove } from "@/features/models/catalogOrder";

type Item = { kind: CatalogMove["kind"]; id: string };
type Drag = Item & {
  pointerId: number; handle: HTMLButtonElement; originX: number; originY: number;
  clientX: number; clientY: number; moved: boolean;
};

/** Handle-only pointer/touch dragging; price inputs and switches never start a drag. */
export function useCatalogReorder(groups: readonly { id: string; models: readonly { id: string }[] }[], onMove: (move: CatalogMove) => void, active: boolean) {
  const root = useRef<HTMLElement>(null);
  const pointer = useRef<Drag | null>(null);
  const [drag, setDrag] = useState<Item | null>(null);
  const [target, setTarget] = useState<string | null>(null);
  function clear() {
    const item = pointer.current;
    pointer.current = null;
    if (item?.handle.hasPointerCapture(item.pointerId)) item.handle.releasePointerCapture(item.pointerId);
    setDrag(null);
    setTarget(null);
  }
  function peers(item: Item) {
    return item.kind === "group" ? groups : groups.find(group => group.models.some(model => model.id === item.id))?.models ?? [];
  }
  function targetAt(item: Item, x: number, y: number) {
    const element = document.elementFromPoint(x, y);
    if (!element || !root.current?.contains(element)) return null;
    const row = element.closest<HTMLElement>(item.kind === "group" ? "[data-group-id]" : "[data-model-id]");
    const id = row?.dataset[item.kind === "group" ? "groupId" : "modelId"];
    return id && id !== item.id && peers(item).some(peer => peer.id === id) ? id : null;
  }
  const hitTest = useRef(targetAt);
  hitTest.current = targetAt;
  useEffect(() => {
    if (!active) { clear(); return; }
    const escape = (event: globalThis.KeyboardEvent) => { if (pointer.current && event.key === "Escape") { event.preventDefault(); clear(); } };
    window.addEventListener("keydown", escape);
    window.addEventListener("blur", clear);
    return () => { window.removeEventListener("keydown", escape); window.removeEventListener("blur", clear); };
  }, [active]);
  useEffect(() => {
    if (!drag) return;
    let frame = 0;
    const track = () => {
      const item = pointer.current;
      if (!item) return;
      const scrollPane = root.current?.closest<HTMLElement>(".relay-content");
      const box = scrollPane?.getBoundingClientRect();
      if (scrollPane && box && item.clientX >= box.left && item.clientX <= box.right) {
        const edge = 48;
        const direction = item.clientY < Math.max(0, box.top) + edge ? -1 : item.clientY > Math.min(innerHeight, box.bottom) - edge ? 1 : 0;
        if (direction) scrollPane.scrollTop += direction * 8;
      }
      setTarget(hitTest.current(item, item.clientX, item.clientY));
      frame = requestAnimationFrame(track);
    };
    frame = requestAnimationFrame(track);
    return () => cancelAnimationFrame(frame);
  }, [drag]);
  function start(event: PointerEvent<HTMLButtonElement>, item: Item) {
    if (!active || pointer.current || event.button !== 0 || !event.isPrimary || peers(item).length < 2) return;
    event.preventDefault();
    const handle = event.currentTarget;
    handle.focus({ preventScroll: true });
    handle.setPointerCapture(event.pointerId);
    pointer.current = {
      ...item, pointerId: event.pointerId, handle, originX: event.clientX, originY: event.clientY,
      clientX: event.clientX, clientY: event.clientY, moved: false,
    };
  }
  function move(event: PointerEvent<HTMLElement>) {
    const item = pointer.current;
    if (!active || !item || item.pointerId !== event.pointerId) return;
    item.clientX = event.clientX;
    item.clientY = event.clientY;
    if (!item.moved) {
      if (Math.hypot(item.clientX - item.originX, item.clientY - item.originY) < 5) return;
      item.moved = true;
      setDrag({ kind: item.kind, id: item.id });
    }
    setTarget(targetAt(item, item.clientX, item.clientY));
  }
  function drop(event: PointerEvent<HTMLElement>) {
    const item = pointer.current;
    if (!item || item.pointerId !== event.pointerId) return;
    const destination = active && item.moved ? targetAt(item, event.clientX, event.clientY) : null;
    clear();
    if (destination) onMove({ kind: item.kind, source: item.id, target: destination });
  }
  function cancel(event: PointerEvent<HTMLElement>) {
    if (pointer.current?.pointerId === event.pointerId) clear();
  }
  function key(event: KeyboardEvent<HTMLButtonElement>, item: Item) {
    if (!active || drag || !["ArrowUp", "ArrowDown", "Home", "End"].includes(event.key)) return;
    event.preventDefault();
    const list = peers(item);
    const index = list.findIndex(peer => peer.id === item.id);
    const next = event.key === "Home" ? 0 : event.key === "End" ? list.length - 1 : index + (event.key === "ArrowUp" ? -1 : 1);
    const destination = list[next];
    if (index >= 0 && destination && destination.id !== item.id) {
      onMove({ kind: item.kind, source: item.id, target: destination.id });
      const button = event.currentTarget;
      requestAnimationFrame(() => button.scrollIntoView({ block: "nearest" }));
    }
  }
  function state(kind: Item["kind"], id: string) {
    const isTarget = drag?.kind === kind && target === id;
    return { "data-dragging": drag?.kind === kind && drag.id === id || undefined, "data-drop-target": isTarget || undefined };
  }
  return { root, start, key, state, pointerEvents: {
    onPointerMove: move, onPointerUp: drop, onPointerCancel: cancel, onLostPointerCapture: cancel,
  } };
}
