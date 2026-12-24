import { useEffect, useRef, useState } from "react";

/** Keep a local choice visible until the saved snapshot agrees. */
export function useSavedChoice(saved: boolean) {
  const [pending, setPending] = useState<boolean | null>(null);
  useEffect(() => {
    if (pending !== null && pending === saved) setPending(null);
  }, [pending, saved]);
  return { value: pending ?? saved, confirm: setPending };
}

/** Show the clicked value until the saved snapshot agrees or the write fails. */
export function usePendingFlag(saved: boolean) {
  const { value: checked, confirm: setPending } = useSavedChoice(saved);
  const [saving, setSaving] = useState(false);
  const inFlight = useRef(false);
  const select = (enabled: boolean, save: () => Promise<boolean>) => {
    if (inFlight.current) return;
    inFlight.current = true;
    setPending(enabled);
    setSaving(true);
    void Promise.resolve().then(save).catch(() => false).then((ok) => {
      if (ok) return;
      setPending((pendingValue) => pendingValue === enabled ? null : pendingValue);
    }).finally(() => {
      inFlight.current = false;
      setSaving(false);
    });
  };
  return { checked, saving, select };
}
