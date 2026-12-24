import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import { createPortal } from "react-dom";
import { observeOverlayPosition } from "@shared/ui/observeOverlayPosition";
import { nextOptionIndex, optionMenuLayout } from "@shared/ui/optionMenuLayout";
import { Check, ChevronDown } from "./Icons";
import { observeOutsideInteraction } from "./observeOutsideInteraction";

function revealOption(panel: HTMLDivElement | null, index: number) {
  const option = panel?.children[index];
  if (!panel || !option) return;
  const { top, bottom } = option.getBoundingClientRect();
  const first = panel.getBoundingClientRect().top + panel.clientTop;
  const last = first + panel.clientHeight;
  if (top < first) panel.scrollTop += top - first;
  else if (bottom > last) panel.scrollTop += bottom - last;
}

export function OptionMenu({ label, value, options, onChange, disabled = false, busy = false, className = "", triggerClassName = "", listClassName = "",
  compact = false, placement = "auto", maxHeight = 280, keepClear, open: controlledOpen, onOpenChange, tooltip, tooltipOnHold, initialFocus, triggerIcon }: {
  label: string;
  value: string;
  options: { value: string; label: string; shortLabel?: string; detail?: string; lang?: string; icon?: ReactNode; disabled?: boolean }[];
  onChange: (value: string) => void;
  disabled?: boolean;
  /** Block changes during an async write without dropping keyboard focus. */
  busy?: boolean;
  className?: string;
  triggerClassName?: string;
  listClassName?: string;
  compact?: boolean;
  placement?: "auto" | "below";
  maxHeight?: number;
  keepClear?: string;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  tooltip?: string;
  tooltipOnHold?: boolean;
  initialFocus?: boolean;
  triggerIcon?: ReactNode;
}) {
  const id = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const search = useRef({ text: "", at: 0 });
  const [localOpen, setLocalOpen] = useState(false);
  const open = !busy && (controlledOpen ?? localOpen);
  const isControlled = controlledOpen !== undefined;
  const setOpen = useCallback((next: boolean) => {
    if (!isControlled) setLocalOpen(next);
    onOpenChange?.(next);
  }, [isControlled, onOpenChange]);
  const [active, setActive] = useState(0);
  const current = options.find(option => option.value === value) ?? options[0];
  const selected = Math.max(0, options.findIndex(option => option.value === value));

  useLayoutEffect(() => {
    if (!open) return;
    const control = trigger.current;
    const boundary = keepClear && control?.closest(".relay-app")?.querySelector(keepClear);
    const place = () => {
      if (!control?.getClientRects().length) { setOpen(false); return; }
      const anchor = control.getBoundingClientRect();
      const panel = list.current;
      if (!panel) return;
      const { margin, gap, belowTop, below, above, minWidth, left: x, opensBelow } = optionMenuLayout(anchor);
      panel.style.minWidth = `${minWidth}px`;
      const down = opensBelow(Math.min(panel.scrollHeight, maxHeight), placement);
      let available = Math.min(maxHeight, down ? below : above);
      let top = belowTop;
      const protectedBox = boundary ? boundary.getBoundingClientRect() : undefined;
      if (down && protectedBox && protectedBox.top < top + available + gap && protectedBox.bottom > top) {
        const width = panel.getBoundingClientRect().width;
        const left = x(width);
        if (left < protectedBox.right && left + width > protectedBox.left) {
          const before = Math.max(0, protectedBox.top - top - gap);
          const afterTop = protectedBox.bottom + gap;
          const after = innerHeight - afterTop - margin;
          const row = panel.firstElementChild?.getBoundingClientRect().height ?? 0;
          // Stay next to the trigger unless there isn't room for one full row.
          if (before < row + 2 * gap && after > before) {
            top = afterTop;
            available = Math.min(maxHeight, after);
          } else available = Math.min(available, before);
        }
      }
      // A temporary expansion would clamp scrollTop and undo scrolling inside the list.
      panel.style.setProperty("--option-available-height", `${available}px`);
      const { width, height } = panel.getBoundingClientRect();
      panel.style.left = `${x(width)}px`;
      panel.style.top = `${down ? top : anchor.top - height - gap}px`;
      panel.style.visibility = "visible";
    };
    place();
    return observeOverlayPosition(place, control, boundary || null);
  }, [open, options.length, placement, maxHeight, keepClear, setOpen]);

  useEffect(() => {
    if (!open) return;
    const dismiss = () => setOpen(false);
    const stopDismissal = observeOutsideInteraction(dismiss, [trigger, list], { events: ["pointerdown", "focusin"] });
    window.addEventListener("blur", dismiss);
    return () => { stopDismissal(); window.removeEventListener("blur", dismiss); };
  }, [open, setOpen]);

  useLayoutEffect(() => {
    if (open) revealOption(list.current, active);
  }, [open, active]);

  function choose(index: number) {
    const option = options[index];
    if (!option || option.disabled) return;
    onChange(option.value);
    setOpen(false);
    trigger.current?.focus({ preventScroll: true });
  }

  const panel = open && <div ref={list} id={id} className={`option-list ${listClassName}`} role="listbox" aria-label={label} aria-orientation="vertical">
    {options.map((option, index) => <button type="button" role="option" tabIndex={-1} id={`${id}-${index}`}
      key={option.value} aria-selected={option.value === value} aria-disabled={option.disabled || undefined} data-active={index === active}
      onPointerDown={event => { if (event.pointerType === "mouse") event.preventDefault(); }}
      onPointerMove={event => { if (!compact && event.pointerType === "mouse") setActive(index); }} onClick={() => choose(index)}>
      <span className="option-value" lang={option.lang}>{option.icon}{option.detail
        ? <span className="option-caption"><span>{option.label}</span>{" "}<small className="option-detail">{option.detail}</small></span>
        : <span>{option.label}</span>}</span>
      {option.value === value ? <Check aria-hidden="true" /> : <span className="option-check" />}
    </button>)}
  </div>;

  function show(index = selected) {
    setActive(index);
    search.current = { text: "", at: 0 };
    trigger.current?.focus({ preventScroll: true });
    setOpen(true);
  }

  function highlight(index: number) {
    if (open) {
      if (index === active) revealOption(list.current, index);
      setActive(index);
    } else show(index);
  }

  return <div className={`option-menu ${className}`.trim()}>
    <button ref={trigger} type="button" role="combobox" className={`${compact ? "" : "option-trigger"} ${triggerClassName}`.trim()} aria-label={compact ? `${label}: ${current?.label}` : label}
      data-relay-tooltip={open ? undefined : tooltip} data-relay-tooltip-press={tooltipOnHold && !open ? "hold" : undefined}
      data-initial-focus={initialFocus || undefined}
      aria-haspopup="listbox" aria-expanded={open} aria-controls={open ? id : undefined}
      aria-disabled={busy || undefined} aria-busy={busy || undefined}
      aria-activedescendant={open ? `${id}-${active}` : undefined} disabled={disabled || options.length === 0}
      onClick={() => { if (busy) return; if (open) setOpen(false); else show(); }}
      onKeyDown={event => {
        if (busy) return;
        if (event.key === "Escape" && open) { event.preventDefault(); setOpen(false); return; }
        if (event.key === "Tab") { if (open) setOpen(false); return; }
        if (["Enter", " "].includes(event.key)) {
          event.preventDefault();
          if (open) choose(active);
          else show();
          return;
        }
        const next = nextOptionIndex(event.key, open ? active : selected, options.length, open);
        if (next >= 0) {
          event.preventDefault();
          highlight(next);
          return;
        }
        if (event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey) {
          event.preventDefault();
          const at = Date.now();
          const text = (at - search.current.at < 600 ? search.current.text : "") + event.key.toLocaleLowerCase();
          const index = options.findIndex(option => option.label.toLocaleLowerCase().startsWith(text)
            || (compact && option.value.toLowerCase().startsWith(text)));
          if (index >= 0) highlight(index);
          search.current = { text, at };
        }
      }}>{triggerIcon ?? <><span className="option-value" lang={current?.lang}>{current?.icon}<span>{current?.shortLabel ?? current?.label}</span></span>{!compact && <ChevronDown aria-hidden="true" />}</>}</button>
    {panel && createPortal(panel, trigger.current?.closest("dialog, [popover]") ?? trigger.current?.closest(".relay-app") ?? document.body)}
  </div>;
}
