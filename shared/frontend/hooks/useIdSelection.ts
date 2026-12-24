import { useMemo, useState } from "react";
import { retainSelectedIds, setSelectionInScope, toggle } from "../collections/collectionHelpers";

/** Store the selection; the caller decides which rows to show, retain or act on. */
export function useIdSelection(initial?: string[] | (() => string[])) {
  const [ids, setIds] = useState<string[]>(initial ?? (() => []));
  const selectedIds = useMemo<ReadonlySet<string>>(() => new Set(ids), [ids]);
  const actions = useMemo(() => {
    const setInScope = (scope: readonly string[], checked: boolean) =>
      setIds(current => setSelectionInScope(current, scope, checked));
    return {
      clear: () => setIds([]),
      replace: (next: string[]) => setIds(next),
      toggle: (id: string) => setIds(current => toggle(current, id)),
      setInScope,
      deselect: (scope: readonly string[]) => setInScope(scope, false),
      retain: <T extends { id: string }>(rows: readonly T[], key?: (row: T) => string) =>
        setIds(current => retainSelectedIds(current, rows, key)),
    };
  }, [setIds]);
  return { ids, selectedIds, ...actions };
}
