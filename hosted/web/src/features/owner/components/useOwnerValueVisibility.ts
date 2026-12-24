import { useState } from "react";

function useVisibilityPreference(key: string, defaultVisible: boolean) {
  const [visible, setVisible] = useState(() => {
    try {
      const saved = localStorage.getItem(key);
      if (saved === "true" || saved === "false") return saved === "true";
    } catch { /* Storage is optional. */ }
    return defaultVisible;
  });

  function toggle() {
    const next = !visible;
    setVisible(next);
    try { localStorage.setItem(key, String(next)); } catch { /* Keep the current choice. */ }
  }

  return { visible, toggle };
}

export function useOwnerValueVisibility() {
  const account = useVisibilityPreference("relay-hosted-account-values-visible", true);
  const source = useVisibilityPreference("relay-hosted-source-values-visible", true);
  return { account, source };
}

export type OwnerValueVisibility = ReturnType<typeof useOwnerValueVisibility>;
