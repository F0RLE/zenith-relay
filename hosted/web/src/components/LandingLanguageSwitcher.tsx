import { useEffect, useLayoutEffect, useState } from "react";
import { locales } from "../i18n/catalog";
import { languageCode } from "../i18n/registry";
import { useLanguagePicker } from "./useLanguagePicker";
import "./language-switcher.css";
import "./landing-language-switcher.css";

const previousControl = (root: HTMLDivElement) => root.closest(".landing-header-inner")?.querySelector(".landing-brand") ?? null;

/** Opens left into free header space without moving its neighboring controls. */
export function LandingLanguageSwitcher({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const { locale, t, selected, id, root, trigger, list, show, close, choose, openWithKey, matchKey } = useLanguagePicker(open, onOpenChange, previousControl);
  const [active, setActive] = useState(selected);
  const [width, setWidth] = useState(40);
  const [edges, setEdges] = useState({ start: false, end: false });

  function syncEdges() {
    const element = list.current;
    if (!element) return;
    setEdges({ start: element.scrollLeft > 1, end: element.scrollLeft + element.clientWidth < element.scrollWidth - 1 });
  }

  function showAt(index = selected) {
    setActive(index);
    show();
  }

  useLayoutEffect(() => {
    if (!open) return;
    const header = root.current?.closest(".landing-header-inner");
    const brand = header?.querySelector(".landing-brand");
    const context = header?.querySelector(".landing-header-context");
    const measure = () => {
      const box = root.current?.getBoundingClientRect();
      if (!box || !brand) return;
      const start = Math.max(brand.getBoundingClientRect().right, context?.getBoundingClientRect().right ?? 0);
      setWidth(Math.min(locales.length * box.width + (locales.length - 1) * 4, Math.max(box.width, box.right - start - 12)));
    };
    measure();
    const observer = new ResizeObserver(measure);
    if (header) observer.observe(header);
    if (brand) observer.observe(brand);
    if (context) observer.observe(context);
    window.addEventListener("resize", measure);
    return () => { observer.disconnect(); window.removeEventListener("resize", measure); };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    list.current?.querySelector('[data-active="true"]')?.scrollIntoView({ block: "nearest", inline: "nearest" });
    syncEdges();
  }, [open, active, width]);

  useEffect(() => {
    if (!open) return;
    const element = list.current;
    const scroll = (event: WheelEvent) => {
      if (!element || event.ctrlKey || element.scrollWidth <= element.clientWidth) return;
      const delta = Math.abs(event.deltaX) > Math.abs(event.deltaY) ? event.deltaX : event.deltaY;
      if (!delta) return;
      event.preventDefault();
      element.scrollLeft += delta * (event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? element.clientWidth : 1);
    };
    element?.addEventListener("wheel", scroll, { passive: false });
    return () => element?.removeEventListener("wheel", scroll);
  }, [open, list]);

  return <div ref={root} className="language-switcher landing-language-switcher" data-open={open || undefined}>
    <button ref={trigger} type="button" role="combobox" className="key-button key-secondary language-trigger"
      aria-label={`${t("language.label")}: ${locales[selected]!.label}`} aria-haspopup="listbox" aria-expanded={open}
      aria-controls={open ? id : undefined} aria-hidden={open || undefined} tabIndex={open ? -1 : 0}
      onClick={() => showAt()} onKeyDown={event => openWithKey(event, showAt)}>
      <span className="language-code" aria-hidden="true">{languageCode(locale)}</span>
    </button>
    <div ref={list} id={id} className="landing-language-choices" style={{ width }} role="listbox" aria-label={t("language.label")}
      data-scroll-start={edges.start || undefined} data-scroll-end={edges.end || undefined} onScroll={syncEdges}
      aria-orientation="horizontal" aria-activedescendant={open ? `${id}-${active}` : undefined}
      aria-hidden={!open || undefined} inert={!open} tabIndex={open ? 0 : -1}
      onKeyDown={event => {
        if (event.key === "Escape") { event.preventDefault(); close("trigger"); return; }
        if (event.key === "Tab") { event.preventDefault(); close(event.shiftKey ? "previous" : "next"); return; }
        if (event.key === "Enter" || event.key === " ") { event.preventDefault(); choose(active); return; }
        if (["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End"].includes(event.key)) {
          event.preventDefault();
          setActive(index => event.key === "Home" ? 0 : event.key === "End" ? locales.length - 1
            : (index + (["ArrowRight", "ArrowDown"].includes(event.key) ? 1 : -1) + locales.length) % locales.length);
          return;
        }
        const match = matchKey(event);
        if (match !== undefined) setActive(match);
      }}>
      {locales.map((entry, index) => <button key={entry.code} id={`${id}-${index}`} type="button" role="option"
        className="landing-language-choice" lang={entry.code} aria-label={entry.label}
        aria-selected={entry.code === locale} data-active={active === index} tabIndex={-1}
        onPointerDown={event => { if (event.pointerType === "mouse") event.preventDefault(); }} onClick={() => choose(index)}>
        <span className="language-code" aria-hidden="true">{languageCode(entry.code)}</span>
      </button>)}
    </div>
  </div>;
}
