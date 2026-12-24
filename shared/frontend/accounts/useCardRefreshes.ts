import { useCallback, useRef, useState } from "react";

type RefreshState = "pending" | "failed";

export function hasPendingCard(states: ReadonlyMap<string, RefreshState>, ids?: readonly string[]) {
  if (!states.size) return false;
  if (ids) return ids.some(id => states.get(id) === "pending");
  for (const state of states.values()) if (state === "pending") return true;
  return false;
}

/** Card state outlives the mounted grid. A double click cannot start a second read. */
export function useCardRefreshes() {
  const pending = useRef(new Set<string>());
  const [states, setStates] = useState<ReadonlyMap<string, RefreshState>>(() => new Map());
  const start = useCallback((id: string) => {
    const group = pending.current;
    if (group.has(id)) return;
    group.add(id);
    setStates(previous => new Map(previous).set(id, "pending"));
    return (ok: boolean) => {
      if (group !== pending.current || !group.delete(id)) return;
      setStates(previous => {
        const next = new Map(previous);
        if (ok) next.delete(id);
        else next.set(id, "failed");
        return next;
      });
    };
  }, []);
  const reset = useCallback(() => {
    pending.current = new Set();
    setStates(new Map());
  }, []);
  const hasPending = useCallback(() => pending.current.size > 0, []);
  return { states, start, reset, hasPending };
}
