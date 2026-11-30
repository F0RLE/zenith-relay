import { useEffect, useId, useLayoutEffect, useRef, type KeyboardEvent } from "react";
import { locales } from "../i18n/catalog";
import { useLocale } from "../i18n/LocaleProvider";
import { observeOutsideInteraction } from "./observeOutsideInteraction";

type FocusTarget = "trigger" | "previous" | "next";

const previousSibling = (root: HTMLDivElement) => root.previousElementSibling;
const navigationKeys = ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End"];

export function useLanguagePicker(open: boolean, onOpenChange: (open: boolean) => void, previousControl = previousSibling) {
  const { locale, setLocale, t } = useLocale();
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const restore = useRef<FocusTarget | null>(null);
  const search = useRef({ text: "", at: 0 });
  const selected = locales.findIndex(entry => entry.code === locale);

  useLayoutEffect(() => {
    if (open) list.current?.focus({ preventScroll: true });
    else if (restore.current) {
      const target = restore.current === "trigger" ? trigger.current
        : restore.current === "next" ? root.current?.nextElementSibling
        : root.current && previousControl(root.current);
      if (target instanceof HTMLElement) target.focus({ preventScroll: true });
      restore.current = null;
    }
  }, [open, previousControl]);

  useEffect(() => {
    if (!open) return;
    const dismiss = () => onOpenChange(false);
    const stopDismissal = observeOutsideInteraction(dismiss, [root], { events: ["pointerdown", "focusin"] });
    window.addEventListener("blur", dismiss);
    return () => {
      stopDismissal();
      window.removeEventListener("blur", dismiss);
    };
  }, [open, onOpenChange]);

  function show() {
    search.current = { text: "", at: 0 };
    restore.current = null;
    onOpenChange(true);
  }

  function close(focus: FocusTarget) {
    restore.current = focus;
    onOpenChange(false);
  }

  function choose(index: number) {
    setLocale(locales[index]!.code);
    close("trigger");
  }

  function openWithKey(event: KeyboardEvent, showAt: (index: number) => void) {
    if (!navigationKeys.includes(event.key)) return;
    event.preventDefault();
    showAt(event.key === "Home" ? 0 : event.key === "End" ? locales.length - 1 : selected);
  }

  function matchKey(event: KeyboardEvent): number | undefined {
    if (event.key.length !== 1 || event.ctrlKey || event.metaKey || event.altKey) return;
    event.preventDefault();
    const now = Date.now();
    const text = (now - search.current.at < 600 ? search.current.text : "") + event.key.toLocaleLowerCase();
    search.current = { text, at: now };
    const index = locales.findIndex(entry => entry.label.toLocaleLowerCase().startsWith(text) || entry.code.toLowerCase().startsWith(text));
    return index < 0 ? undefined : index;
  }

  return { locale, t, selected, id, root, trigger, list, show, close, choose, openWithKey, matchKey };
}
