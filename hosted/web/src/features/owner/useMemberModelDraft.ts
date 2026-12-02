import { useState } from "react";
import type { ModelFlag } from "../../api/memberModels";

export function useMemberModelDraft(items: readonly ModelFlag[]) {
  const [changes, setChanges] = useState(new Map<string, boolean>());
  const flags = new Map(items.map(row => [row.model, changes.get(row.model) ?? row.allowed]));
  function change(model: string, allowed: boolean) {
    const initial = items.find(row => row.model === model);
    if (!initial) return;
    setChanges(current => {
      const next = new Map(current);
      if (initial.allowed === allowed) next.delete(model);
      else next.set(model, allowed);
      return next;
    });
  }
  return { flags, changes, change, clear: () => setChanges(new Map<string, boolean>()) };
}
