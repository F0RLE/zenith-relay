import { useEffect, useRef, useState } from "react";
import { createQuotaLimitEditor, quotaLimitThumb } from "./quotaLimitEditor";

export function useQuotaLimitEditor({ basisPoints, disabled = false, holdOrder, save }: {
  basisPoints: number;
  disabled?: boolean;
  holdOrder?: (() => () => void) | undefined;
  save: (limit: number) => Promise<boolean> | void;
}) {
  const [draft, setDraft] = useState<number | null>(null);
  const [saving, setSaving] = useState<number | null>(null);
  const inFlight = useRef(false);
  const [editor] = useState(() => createQuotaLimitEditor(setDraft));
  useEffect(() => editor.dispose, [editor]);

  const isBlocked = () => disabled || inFlight.current;
  async function commit(next: number) {
    if (isBlocked() || next === basisPoints) return;
    inFlight.current = true;
    setSaving(next);
    try {
      await save(next);
    } finally {
      inFlight.current = false;
      setSaving(null);
    }
  }

  const value = draft ?? saving ?? basisPoints;
  const blocked = disabled || saving !== null;
  return {
    value,
    blocked,
    editing: draft !== null || saving !== null,
    commit,
    rangeProps: {
      type: "range" as const,
      value: quotaLimitThumb(value),
      "aria-disabled": blocked || undefined,
      ...editor.rangeProps({ limit: basisPoints, save: next => void commit(next), isSaving: isBlocked, holdOrder }),
    },
  };
}
