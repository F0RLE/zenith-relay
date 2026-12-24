import { useCallback, useState, type Dispatch, type SetStateAction } from "react";
import { createControlReadGate } from "@/api/control";

export function useControlEdits(setRefreshing?: Dispatch<SetStateAction<boolean>>) {
  const [reload, setReload] = useState(0);
  const [busy, setBusy] = useState(false);
  const [gate] = useState(() => createControlReadGate(() => {
    setRefreshing?.(true);
    setReload(n => n + 1);
  }));

  const startWrite = useCallback(() => {
    if (!gate.startWrite()) return false;
    setBusy(true);
    return true;
  }, [gate]);
  const finishWrite = useCallback(() => {
    gate.finishWrite();
    setBusy(false);
  }, [gate]);

  return { gate, reload, busy, refresh: gate.refresh, startWrite, finishWrite };
}
