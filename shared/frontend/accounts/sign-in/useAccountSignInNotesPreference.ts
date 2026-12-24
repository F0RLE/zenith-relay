import { useState } from "react";

const storageKey = "relay.signInNotesExpanded";

export function useAccountSignInNotesPreference(defaultExpanded = false) {
  const [expanded, setExpanded] = useState(() => {
    try {
      const saved = localStorage.getItem(storageKey);
      if (saved !== null) return saved === "1";
    } catch {
      // Storage can be blocked without preventing sign-in.
    }
    return defaultExpanded;
  });

  function toggle() {
    const next = !expanded;
    setExpanded(next);
    try { localStorage.setItem(storageKey, next ? "1" : "0"); } catch { /* Optional preference. */ }
  }

  return { expanded, toggle };
}
