type InventoryState = {
  inPool?: boolean | undefined;
  paused?: boolean | undefined;
  error?: boolean | undefined;
};

export const inventoryFilters = ["all", "pool", "outside", "error", "disabled"] as const;
export type InventoryFilter = typeof inventoryFilters[number];

export function isInventoryFilter(value: string): value is InventoryFilter {
  return inventoryFilters.some(filter => filter === value);
}

export function activeInventoryFilterCount(values: readonly string[]) {
  return values.filter(value => value !== "all").length;
}

export function matchesInventoryFilter(state: InventoryState, filter: InventoryFilter) {
  switch (filter) {
    case "all": return true;
    case "pool": return state.inPool === true;
    case "outside": return state.inPool === false;
    case "error": return state.error === true;
    case "disabled": return state.paused === true;
  }
}

/** Count the complete inventory, not the search results. Statuses can overlap. */
export function inventoryCounts<T>(items: Iterable<T>, describe: (item: T) => InventoryState) {
  const counts = { total: 0, inPool: 0, withErrors: 0, disabled: 0 };
  for (const item of items) {
    const state = describe(item);
    counts.total++;
    if (state.inPool) counts.inPool++;
    if (state.error) counts.withErrors++;
    if (state.paused) counts.disabled++;
  }
  return counts;
}
