import { useCallback, useLayoutEffect, useRef } from "react";

/** Memoized rows must dispatch to the latest committed rules, not the revision
 * that was current when the row last changed. Only call from event handlers. */
export function useRowAction<Args extends unknown[], Result>(action: (...args: Args) => Result) {
  const latest = useRef(action);
  useLayoutEffect(() => { latest.current = action; }, [action]);
  return useCallback((...args: Args) => latest.current(...args), []);
}
