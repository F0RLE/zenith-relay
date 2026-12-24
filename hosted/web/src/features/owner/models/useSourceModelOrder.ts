import { useEffect, useMemo, useState } from "react";
import { readControlOnce, shouldDiscardReadSnapshot } from "@/api/control";
import { readModelDisplayOrder, type CatalogIdentity } from "@/api/models/catalog";

// Paid sources use exact IDs. Wait for the owner's layout before showing the
// rules, but keep the editor usable if the optional catalog read fails.
export function useSourceModelOrder(rows: readonly unknown[] | undefined) {
  const [layout, setLayout] = useState<readonly CatalogIdentity[] | null>();
  useEffect(() => {
    if (!rows) return;
    return readControlOnce(readModelDisplayOrder, ({ items }) => setLayout(items),
      error => setLayout(previous => shouldDiscardReadSnapshot(error) ? null : previous ?? null), { timeoutMs: 3_000 });
  }, [rows]);
  return useMemo(() => ({
    pending: layout === undefined,
    publishers: layout ? new Map(layout.map(item => [item.model, item.publisher])) : undefined,
    order: layout?.map(item => item.model) ?? [],
  }), [layout]);
}
