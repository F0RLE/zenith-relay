import { rowsInScope, selectionState } from "@shared/collections/collectionHelpers";
import { useIdSelection } from "@shared/hooks/useIdSelection";

export function useResourceSelection<T extends { id: string }>(visible: readonly T[], key: (item: T) => string = item => item.id) {
  const { selectedIds, clear, deselect, toggle, replace } = useIdSelection();
  const selected = rowsInScope(visible, selectedIds, key);
  const { checked } = selectionState(visible.length, selected.length);
  return {
    selected,
    selectedIds,
    clear,
    deselect,
    toggle,
    toggleAll: () => replace(checked ? [] : visible.map(key)),
  };
}
