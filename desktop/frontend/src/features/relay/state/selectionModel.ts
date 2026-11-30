export { toggle as toggleSelectedId } from "../../../../../../shared/frontend/collectionHelpers";

/** Prune against the full inventory, not the filtered view. */
export function retainSelectedIds(selectedIds: string[], rows: readonly { id: string }[]): string[] {
  if (!selectedIds.length) return selectedIds;
  const available = new Set(rows.map((row) => row.id));
  const retained = selectedIds.filter((id) => available.has(id));
  return retained.length === selectedIds.length ? selectedIds : retained;
}

/** Change only the visible group, preserving selections hidden by a filter. */
export function setVisibleIdsSelected(
  selectedIds: readonly string[],
  visibleIds: readonly string[],
  selected: boolean,
): string[] {
  if (selected) return [...new Set([...selectedIds, ...visibleIds])];
  const visible = new Set(visibleIds);
  return selectedIds.filter((selectedId) => !visible.has(selectedId));
}
