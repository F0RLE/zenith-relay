import { useState } from "react";
import { createControlReadGate } from "../../api/control";

export function useControlEdits() {
  const [reload, setReload] = useState(0);
  const [busy, setBusy] = useState(false);
  const [gate] = useState(() => createControlReadGate(() => setReload(n => n + 1)));

  function startWrite() {
    if (!gate.startWrite()) return false;
    setBusy(true);
    return true;
  }
  function finishWrite() {
    gate.finishWrite();
    setBusy(false);
  }

  return { gate, reload, busy, refresh: gate.refresh, startWrite, finishWrite };
}
