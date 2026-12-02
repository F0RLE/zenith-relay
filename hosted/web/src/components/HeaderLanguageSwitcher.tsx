import { useEffect, useRef, useState } from "react";
import type { CSSProperties } from "react";
import { locales } from "../i18n/catalog";
import { languageCode } from "../i18n/registry";
import { ChevronLeft, ChevronRight } from "./Icons";
import { useLanguagePicker } from "./useLanguagePicker";
import "./language-switcher.css";
import "./header-language-switcher.css";

const wrap = (index: number) => ((index % locales.length) + locales.length) % locales.length;

export function HeaderLanguageSwitcher({ open, onOpenChange, align = "center" }: {
  open: boolean; onOpenChange: (open: boolean) => void; align?: "center" | "end";
}) {
  const { locale, t, selected, id, root, trigger, list, show, close, choose, openWithKey, matchKey } = useLanguagePicker(open, onOpenChange);
  const rail = useRef<HTMLDivElement>(null);
  const wheel = useRef(0);
  // Unwrapped positions retain the choice's DOM identity while rolling.
  const [cursor, setCursor] = useState(selected);
  const [session, setSession] = useState(0);
  const current = locales[selected]!;
  const slots = [-2, -1, 0, 1, 2].map(offset => cursor + offset);

  function showAt(index = selected) {
    setCursor(index);
    setSession(value => value + 1);
    wheel.current = 0;
    show();
  }

  function chooseSlot(index: number) {
    setCursor(index);
    choose(wrap(index));
  }

  function preview(index: number) {
    setCursor(current => {
      const distance = wrap(index - wrap(current));
      return current + (distance > locales.length / 2 ? distance - locales.length : distance);
    });
  }

  useEffect(() => {
    if (!open) return;
    const element = rail.current;
    const scroll = (event: WheelEvent) => {
      if (event.ctrlKey) return; // Preserve browser zoom gestures.
      const delta = Math.abs(event.deltaX) > Math.abs(event.deltaY) ? event.deltaX : event.deltaY;
      if (!delta) return;
      event.preventDefault();
      const normalized = delta * (event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? 120 : 1);
      if (Math.sign(normalized) !== Math.sign(wheel.current)) wheel.current = 0;
      wheel.current += normalized;
      if (Math.abs(wheel.current) >= 40) {
        const direction = Math.sign(wheel.current);
        setCursor(index => index + direction);
        wheel.current = 0;
      }
    };
    element?.addEventListener("wheel", scroll, { passive: false });
    return () => element?.removeEventListener("wheel", scroll);
  }, [open]);

  return <div ref={root} className="language-switcher language-roller" data-align={align} data-open={open || undefined}>
    <button ref={trigger} type="button" role="combobox" className="language-roller-trigger" aria-label={`${t("language.label")}: ${current.label}`}
      aria-haspopup="listbox" aria-expanded={open} aria-controls={open ? id : undefined} aria-hidden={open || undefined} tabIndex={open ? -1 : 0}
      onClick={() => showAt()} onKeyDown={event => openWithKey(event, showAt)}>
      <span className="language-code" data-locale={locale} aria-hidden="true">{languageCode(locale)}</span>
    </button>
    <div ref={rail} className="language-roller-rail" aria-hidden={!open || undefined} inert={!open}
      onKeyDown={event => {
        if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); close("trigger"); return; }
        if (event.key === "Tab") {
          // Workspace companions are inert until the rail closes.
          if (align === "center") {
            event.preventDefault();
            close(event.shiftKey ? "previous" : "next");
          }
          return;
        }
        if (["Enter", " "].includes(event.key)) {
          if (event.target instanceof HTMLElement && event.target.closest(".language-roller-step")) return;
          event.preventDefault(); chooseSlot(cursor); return;
        }
        if (["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End"].includes(event.key)) {
          event.preventDefault();
          if (event.key === "Home" || event.key === "End") preview(event.key === "Home" ? 0 : locales.length - 1);
          else setCursor(index => index + (["ArrowRight", "ArrowDown"].includes(event.key) ? 1 : -1));
          return;
        }
        const match = matchKey(event);
        if (match !== undefined) preview(match);
      }}>
      <button type="button" className="language-roller-step" data-direction="previous" tabIndex={-1}
        aria-label={`${t("language.previous")}: ${locales[wrap(cursor - 1)]!.label}`}
        onPointerDown={event => event.preventDefault()} onClick={() => { setCursor(index => index - 1); list.current?.focus({ preventScroll: true }); }}><ChevronLeft /></button>
      <div ref={list} id={id} className="language-roller-list" role="listbox" tabIndex={open ? 0 : -1} aria-label={t("language.label")} aria-hidden={!open || undefined} inert={!open}
        aria-orientation="horizontal" aria-activedescendant={open ? `${id}-${session}-${cursor}` : undefined}>
      {slots.map(index => {
        const entry = locales[wrap(index)]!;
        const offset = index - cursor;
        return <button type="button" role="option" key={`${session}-${index}`} id={`${id}-${session}-${index}`} lang={entry.code} aria-label={entry.label}
          aria-setsize={locales.length} aria-posinset={wrap(index) + 1}
          aria-selected={index === cursor} aria-hidden={offset !== 0 || undefined} data-active={index === cursor} data-outside={offset !== 0 || undefined} tabIndex={-1}
          style={{ "--language-slot": offset } as CSSProperties}
          onPointerDown={event => event.preventDefault()} onClick={() => chooseSlot(index)}>
          <span className="language-code" data-locale={entry.code} aria-hidden="true">{languageCode(entry.code)}</span>
        </button>;
      })}
      </div>
      <button type="button" className="language-roller-step" data-direction="next" tabIndex={-1}
        aria-label={`${t("language.next")}: ${locales[wrap(cursor + 1)]!.label}`}
        onPointerDown={event => event.preventDefault()} onClick={() => { setCursor(index => index + 1); list.current?.focus({ preventScroll: true }); }}><ChevronRight /></button>
    </div>
  </div>;
}
