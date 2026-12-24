import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { createPortal } from "react-dom";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { X } from "@shared/ui/Icons";
import { defaultLocale, isMessageKey, isLocaleLoaded, loadLocale, localeDefinition, localeStorageKey, resolveLocale, translate } from "./catalog";
import type { Locale } from "./catalog";
import type { Translator } from "./types";
import { desktopAppearance, readDesktopAppearance, subscribeToDesktopAppearance } from "../components/desktopAppearance";
import "./locale-status.css";

type LocaleContextValue = {
  locale: Locale;
  ready: boolean;
  setLocale: (locale: Locale) => void;
  t: Translator;
  /** Known presentation labels only. Never pass account/key names or raw provider content. */
  localize: (message: string) => string;
};

const LocaleContext = createContext<LocaleContextValue | null>(null);

function LocaleLoadError({ message, children }: { message: string; children: ReactNode }) {
  // A native modal makes even a fixed notice in the page behind it inert.
  const currentLayer = () => document.activeElement?.closest("dialog[open]")
    ?? Array.from(document.querySelectorAll("dialog:modal")).at(-1) ?? document.querySelector(".relay-app") ?? document.body;
  const [layer, setLayer] = useState(currentLayer);
  useEffect(() => {
    const update = () => setLayer(currentLayer());
    const observer = new MutationObserver(update);
    observer.observe(document.body, { subtree: true, attributes: true, attributeFilter: ["open"], childList: true });
    update();
    return () => observer.disconnect();
  }, []);
  return createPortal(<FailureNotice className="relay-problem-floating" message={message}>{children}</FailureNotice>, layer);
}

function readStoredLocale() {
  const desktop = readDesktopAppearance();
  if (desktop?.integrated) return resolveLocale(desktop.locale);
  try { return resolveLocale(localStorage.getItem(localeStorageKey) ?? desktop?.locale); }
  catch { return resolveLocale(desktop?.locale); }
}

export function LocaleProvider({ children }: { children: ReactNode }) {
  const [initialLocale] = useState(readStoredLocale);
  const [locale, updateLocale] = useState(() => isLocaleLoaded(initialLocale) ? initialLocale : defaultLocale);
  const [ready, setReady] = useState(() => locale === initialLocale);
  const [failed, setFailed] = useState<Locale | null>(null);
  const requestId = useRef(0);

  const selectLocale = useCallback((next: Locale, persist: boolean) => {
    const selected = resolveLocale(next);
    const id = ++requestId.current;
    setFailed(null);
    const commit = () => {
      if (id !== requestId.current) return;
      updateLocale(selected);
      setReady(true);
      if (persist) {
        try { localStorage.setItem(localeStorageKey, selected); }
        catch { /* Language switching also works without browser storage. */ }
      }
    };
    if (isLocaleLoaded(selected)) commit();
    else void loadLocale(selected).then(commit, () => {
      if (id !== requestId.current) return;
      setFailed(selected);
      setReady(true);
    });
  }, []);
  const setLocale = useCallback((next: Locale) => selectLocale(next, !desktopAppearance?.integrated), [selectLocale]);

  useEffect(() => {
    let previous: Locale | undefined;
    const stop = subscribeToDesktopAppearance(appearance => {
      const next = resolveLocale(appearance.locale);
      if (previous === next) return;
      previous = next;
      selectLocale(next, false);
    });
    if (!stop) selectLocale(initialLocale, false);
    return () => { stop?.(); requestId.current++; };
  }, [initialLocale, selectLocale]);

  useEffect(() => {
    document.documentElement.lang = locale;
    document.documentElement.dir = localeDefinition(locale).direction;
  }, [locale]);

  useEffect(() => {
    if (desktopAppearance?.integrated) return;
    function sync(event: StorageEvent) {
      if (event.key === localeStorageKey || event.key === null) selectLocale(resolveLocale(event.newValue), false);
    }
    window.addEventListener("storage", sync);
    return () => window.removeEventListener("storage", sync);
  }, [selectLocale]);

  const value = useMemo<LocaleContextValue>(() => ({ locale, ready, setLocale, t: (key, params) => translate(locale, key, params), localize: message => isMessageKey(message) ? translate(locale, message) : message }), [locale, ready, setLocale]);
  return <LocaleContext.Provider value={value}>
    {children}
    {failed && <LocaleLoadError message={value.t("language.loadError")}>
      <button type="button" onClick={() => setLocale(failed)}>{value.t("common.retry")}</button>
      <button type="button" aria-label={value.t("common.close")} onClick={() => setFailed(null)}><X /></button>
    </LocaleLoadError>}
  </LocaleContext.Provider>;
}

export function useLocale() {
  const context = useContext(LocaleContext);
  if (!context) throw new Error("useLocale must be used within LocaleProvider");
  return context;
}
