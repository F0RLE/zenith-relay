import { useEffect, useRef, useState, type MouseEvent } from "react";
import { flushSync } from "react-dom";
import { useThemeTransition } from "@shared/hooks/useThemeTransition";
import { readDesktopAppearance, subscribeToDesktopAppearance } from "./desktopAppearance";

export type Theme = "light" | "dark";
const storageKey = "relay-hosted-theme";

export function useTheme() {
  const [theme, setTheme] = useState<Theme>(() => {
    const desktop = readDesktopAppearance();
    if (desktop?.integrated && (desktop.theme === "light" || desktop.theme === "dark")) return desktop.theme;
    try {
      const saved = localStorage.getItem(storageKey);
      if (saved === "light" || saved === "dark") return saved;
    } catch { /* Theme storage is optional. */ }
    if (desktop?.theme === "light" || desktop?.theme === "dark") return desktop.theme;
    return matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  });
  const current = useRef(theme);
  const [chromeTheme, setChromeTheme] = useState(theme);
  const transition = useThemeTransition();

  useEffect(() => subscribeToDesktopAppearance(({ theme: next }) => {
    if (next !== "light" && next !== "dark") return;
    current.current = next;
    setTheme(next);
    setChromeTheme(next);
  }), []);

  function toggleTheme(event?: MouseEvent<HTMLButtonElement>) {
    const next = current.current === "light" ? "dark" : "light";
    current.current = next;
    const origin = event?.currentTarget;
    transition({
      origin,
      // A mobile toolbar resize should not discard the only visible theme animation.
      fadeOnly: !!origin?.closest(".landing-home") && matchMedia("(pointer: coarse)").matches,
      apply() {
        flushSync(() => setTheme(next));
        try { localStorage.setItem(storageKey, next); } catch { /* Keep the current page usable. */ }
      },
      onSettled: () => setChromeTheme(next),
    });
  }
  return { theme, chromeTheme, toggleTheme };
}
