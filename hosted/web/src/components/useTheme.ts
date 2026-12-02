import { useEffect, useRef, useState } from "react";
import type { MouseEvent } from "react";
import { flushSync } from "react-dom";
import "./theme-transition.css";

export type Theme = "light" | "dark";
const storageKey = "relay-hosted-theme";

function revealClip(width: number, height: number, x: number, y: number, radius: number) {
  // Cubic segments keep the same shape topology from radius zero on the compositor.
  const handle = radius * (4 * (Math.SQRT2 - 1) / 3);
  const left = x - radius, right = x + radius, top = y - radius, bottom = y + radius;
  const outline = `M0 0 H${width} V${height} H0 Z`;
  const hole = [
    `M${x} ${top}`,
    `C${x + handle} ${top} ${right} ${y - handle} ${right} ${y}`,
    `C${right} ${y + handle} ${x + handle} ${bottom} ${x} ${bottom}`,
    `C${x - handle} ${bottom} ${left} ${y + handle} ${left} ${y}`,
    `C${left} ${y - handle} ${x - handle} ${top} ${x} ${top} Z`,
  ].join(" ");
  return `path(evenodd, "${outline} ${hole}")`;
}

export function useTheme() {
  const [theme, setTheme] = useState<Theme>(() => {
    try {
      const saved = localStorage.getItem(storageKey);
      if (saved === "light" || saved === "dark") return saved;
    } catch { /* Theme storage is optional. */ }
    return matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  });
  const current = useRef(theme);
  const [chromeTheme, setChromeTheme] = useState(theme);
  const generation = useRef(0);
  const stopTransition = useRef<(() => void) | null>(null);
  const fadeTimer = useRef<number | undefined>(undefined);

  useEffect(() => () => {
    generation.current++;
    stopTransition.current?.();
    window.clearTimeout(fadeTimer.current);
    document.documentElement.removeAttribute("data-theme-transition");
    document.documentElement.removeAttribute("data-theme-fade");
  }, []);

  function toggleTheme(event?: MouseEvent<HTMLButtonElement>) {
    const next = current.current === "light" ? "dark" : "light";
    current.current = next;
    const token = ++generation.current;
    stopTransition.current?.();
    stopTransition.current = null;
    window.clearTimeout(fadeTimer.current);
    const root = document.documentElement;
    root.removeAttribute("data-theme-transition");
    root.removeAttribute("data-theme-fade");
    let applied = false;
    const apply = () => {
      if (generation.current !== token || applied) return;
      applied = true;
      flushSync(() => setTheme(next));
      try { localStorage.setItem(storageKey, next); } catch { /* Keep the current page usable. */ }
    };
    const reducedMotion = matchMedia("(prefers-reduced-motion: reduce)").matches;
    const fallback = () => {
      if (generation.current !== token) return;
      root.removeAttribute("data-theme-transition");
      if (!reducedMotion) {
        root.setAttribute("data-theme-fade", "");
        fadeTimer.current = window.setTimeout(() => {
          root.removeAttribute("data-theme-fade");
          setChromeTheme(next);
        }, 200);
      } else setChromeTheme(next);
      apply();
    };
    if (reducedMotion || !document.startViewTransition) { fallback(); return; }

    const box = event?.currentTarget.getBoundingClientRect();
    const { innerWidth: width, innerHeight: height } = window;
    const x = Math.max(0, Math.min(width, box ? box.left + box.width / 2 : width / 2));
    const y = Math.max(0, Math.min(height, box ? box.top + box.height / 2 : height / 2));
    root.setAttribute("data-theme-transition", "capture");
    try {
      const input = new AbortController();
      const active = document.startViewTransition(() => {
        // Capture only the old palette so the revealed page still receives input.
        if (generation.current === token && !input.signal.aborted) root.setAttribute("data-theme-transition", "reveal");
        apply();
      });
      let animation: Animation | undefined;
      function stop() {
        if (input.signal.aborted) return;
        input.abort();
        active.skipTransition();
        animation?.cancel();
      }
      stopTransition.current = stop;
      const options = { capture: true, passive: true, signal: input.signal };
      // Cancel for input, not passive scroll anchoring or a mobile toolbar resize.
      for (const event of ["pointerdown", "touchmove", "wheel", "keydown"]) {
        window.addEventListener(event, stop, options);
      }
      void active.ready.then(() => {
        if (generation.current !== token || input.signal.aborted) return;
        // The captured root can extend below the visible mobile viewport.
        const group = getComputedStyle(root, "::view-transition-group(root)");
        const w = Math.max(width, parseFloat(group.width) || 0);
        const h = Math.max(height, parseFloat(group.height) || 0);
        const radius = Math.hypot(Math.max(x, w - x), Math.max(y, h - y)) + 1;
        animation = root.animate({ clipPath: [revealClip(w, h, x, y, 0), revealClip(w, h, x, y, radius)] }, {
          // Keep the finished mask until the browser removes the old snapshot.
          duration: 450, easing: "cubic-bezier(.35, .12, .22, 1)", fill: "both", pseudoElement: "::view-transition-old(root)",
        });
        return animation.finished;
      }).catch(stop);
      void active.finished.catch(fallback).finally(() => {
        input.abort();
        animation?.cancel();
        if (generation.current !== token) return;
        setChromeTheme(next);
        root.removeAttribute("data-theme-transition");
        stopTransition.current = null;
      });
    } catch { fallback(); }
  }
  return { theme, chromeTheme, toggleTheme };
}
