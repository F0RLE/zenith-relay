import { useEffect, useState } from "react";
import { settingsCommands } from "../api/settings";

/** Re-read on each dialog open. Only an explicit false allows plaintext. */
export function useExportProtection(local = true) {
  const [required, setRequired] = useState<boolean | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  useEffect(() => {
    if (!local) return;
    let active = true;
    void settingsCommands.exportProtection().then(value => {
      if (active) setRequired(value !== false);
    }).catch(() => {
      if (active) { setRequired(true); setUnavailable(true); }
    });
    return () => { active = false; };
  }, [local]);
  return { required, setRequired, unavailable };
}
