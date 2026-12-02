import { useCallback, useState } from "react";

export function useResourceSelection<T extends { id: string }>(visible: readonly T[]) {
  const [ids, setIds] = useState<string[]>([]);
  const selected = visible.filter(item => ids.includes(item.id));
  const clear = useCallback(() => setIds([]), []);
  return {
    selected,
    clear,
    toggle: (id: string) => setIds(current => current.includes(id) ? current.filter(value => value !== id) : [...current, id]),
    toggleAll: () => setIds(selected.length === visible.length ? [] : visible.map(item => item.id)),
  };
}
