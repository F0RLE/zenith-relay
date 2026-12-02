import { createContext, useMemo, useRef, useState } from "react";

export const QuotaEditOrder = createContext<(() => () => void) | undefined>(undefined);

/** Hold only the visual ranks; cards keep receiving current runtime data. */
export function useQuotaEditOrder<T>(items: readonly T[], keyOf: (item: T) => string) {
  const activeEdits = useRef(0);
  const [ranks, setRanks] = useState<ReadonlyMap<string, number> | null>(null);
  const displayItems = useMemo(() => {
    if (!ranks) return items;
    const rank = (item: T) => ranks.get(keyOf(item)) ?? ranks.size;
    return [...items].sort((left, right) => rank(left) - rank(right));
  }, [items, keyOf, ranks]);

  function holdOrder() {
    if (activeEdits.current++ === 0) setRanks(new Map(items.map((item, index) => [keyOf(item), index])));
    return () => { if (--activeEdits.current === 0) setRanks(null); };
  }

  return { displayItems, holdOrder };
}
