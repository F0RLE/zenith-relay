import { useState } from "react";
import type { ModelFlag } from "@/api/accounts/memberModels";

export function useMemberModelDraft(items: readonly ModelFlag[]) {
  const [changes, setChanges] = useState(new Map<string, boolean>());
  const initial = new Map(items.map(row => [row.model, row.allowed]));
  const flags = new Map(Array.from(initial, ([model, allowed]) => [model, changes.get(model) ?? allowed]));
  function change(models: readonly string[], allowed: boolean) {
    setChanges(current => {
      const next = new Map(current);
      for (const model of models) {
        const saved = initial.get(model);
        if (saved === undefined) continue;
        if (saved === allowed) next.delete(model);
        else next.set(model, allowed);
      }
      return next;
    });
  }
  return { flags, changes, change, clear: () => setChanges(new Map<string, boolean>()) };
}
