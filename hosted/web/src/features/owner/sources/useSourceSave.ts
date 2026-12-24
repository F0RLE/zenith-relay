import { useRef, useState } from "react";
import { ControlError } from "@/api/control";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { pendingSourceSave, readSourceReceipt, rememberSourceSave, saveApiSource, type SourceSave } from "@/api/connections/sourceIntake";
import type { MessageKey } from "@/i18n/types";

export function useSourceSave({ csrf, source, onSaved, onCancelled, onSending, onUnconfirmed }: {
  csrf: string; source?: string; onSaved: () => void; onCancelled?: () => void;
  onSending?: () => void; onUnconfirmed?: () => void;
}) {
  const [operation, setOperation] = useState(() => pendingSourceSave(source));
  const [issue, setIssue] = useState<MessageKey>();
  const [busy, setBusy] = useState(false);
  const flight = useRef(false);

  function clearReceipt() {
    rememberSourceSave(undefined, source);
    setOperation(undefined);
  }

  function saved() { clearReceipt(); onSaved(); }

  async function run(action: () => Promise<void>) {
    if (flight.current) return;
    flight.current = true; setBusy(true); setIssue(undefined);
    try { await action(); }
    finally { flight.current = false; setBusy(false); }
  }

  async function checkReceipt(op: string, cancel: boolean) {
    const state = await readSourceReceipt(op, { source, cancelCsrf: cancel ? csrf : undefined });
    if (state === "saved") {
      saved();
    } else if (state === "pending") {
      setIssue("sourceIntake.pending");
    } else {
      clearReceipt();
      if (onCancelled && (cancel || state === "cancelled")) onCancelled();
      else if (state === "not_saved") setIssue("sourceIntake.saveFailed");
    }
    return state;
  }

  function resolve(cancel = false) {
    if (!operation) return;
    return run(async () => {
      try { await checkReceipt(operation, cancel); }
      catch (error) {
        if (!redirectOnOwnerUnauthorized(error)) setIssue("sourceIntake.checkFailed");
      }
    });
  }

  function save(draft: SourceSave) {
    if (operation || draft.edit?.source !== source) return;
    return run(async () => {
      const op = crypto.randomUUID();
      let sent = false;
      const unconfirmed = () => { onUnconfirmed?.(); setOperation(op); };
      try {
        await saveApiSource(csrf, op, draft, () => {
          sent = true;
          rememberSourceSave(op, source);
          onSending?.();
        });
      } catch (error) {
        if (!sent && redirectOnOwnerUnauthorized(error)) return;
        if (error instanceof ControlError && (error.code === "invalid_source_intake_secret"
          || source && error.code === "source_intake_conflict")) {
          if (!source) clearReceipt();
          else if (sent) {
            // Withdraw the rejected edit before allowing another upload.
            try {
              const state = await checkReceipt(op, true);
              if (state === "saved") return;
              if (state === "pending") { unconfirmed(); return; }
            } catch { unconfirmed(); return; }
          }
          setIssue(source && error.status === 409 ? "source.configurationChanged" : "sourceIntake.secretInvalid");
        } else if (sent) unconfirmed();
        else setIssue("sourceIntake.saveFailed");
        return;
      }
      saved();
    });
  }

  return { operation, busy, inFlight: () => flight.current, issue, setIssue, save, resolve,
    status: issue ?? (operation ? "sourceIntake.unconfirmed" as const : undefined) };
}
