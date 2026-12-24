import { expect, test } from "bun:test";
import { inventoryCounts, inventoryFilters, isInventoryFilter, matchesInventoryFilter } from "@shared/connections/connectionInventory";

test("connection filters and summary counts share overlapping states without treating unknown membership as outside", () => {
  const rows = [
    { inPool: true, error: true, paused: true },
    { inPool: false, error: true },
    { inPool: true },
    { paused: true },
  ];
  const counts = inventoryCounts(rows.values(), row => row);
  expect(counts).toEqual({ total: 4, inPool: 2, withErrors: 2, disabled: 2 });
  const shown = Object.fromEntries(inventoryFilters.map(filter => [
    filter, rows.filter(row => matchesInventoryFilter(row, filter)).length,
  ]));
  expect(shown).toEqual({ all: counts.total, pool: counts.inPool, outside: 1, error: counts.withErrors, disabled: counts.disabled });
  expect(inventoryFilters.every(isInventoryFilter)).toBe(true);
  expect(isInventoryFilter("revoked")).toBe(false);
});
