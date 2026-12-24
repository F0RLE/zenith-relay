import {
  editableLoginFields,
  emptyLoginNotes,
  type AccountLoginValues,
  type EditableLoginNotes,
  type LoginNotePatch,
} from "@shared/accounts/sign-in/loginNotes";
import type { relayCommands } from "./api/commands";
import type { AccountLoginDetails } from "./api/types";

export type AccountLoginDraft = AccountLoginValues;

export function loginDraftFromDetails(details: AccountLoginDetails): AccountLoginDraft {
  return {
    email: details.email ?? "",
    emailLink: details.emailLink ?? "",
    phone: details.phone ?? "",
    password: details.password ?? "",
    totpSecret: details.totpSecret ?? "",
  };
}

export function editedLoginNotes(saved: AccountLoginDraft, edits: LoginNotePatch): AccountLoginDraft | null {
  return editableLoginFields.some(field => edits[field] !== undefined && edits[field] !== saved[field])
    ? { ...saved, ...edits } : null;
}

export type SignInNotesDraft = ReturnType<typeof createSignInNotesDraft>;

// One writer outlives the optional Notes panel, method changes and cancellation.
// Start the first write on input; while it runs only the latest edit matters.
export function createSignInNotesDraft(storage: Pick<typeof relayCommands, "revealLoginDraft" | "saveLoginDraft">) {
  let unsaved: EditableLoginNotes | undefined;
  let saving: Promise<void> | undefined;
  let revision: string | null = null;
  let reviewed = false;

  async function persist() {
    while (unsaved) {
      const fields = unsaved;
      try {
        revision = await storage.saveLoginDraft(fields);
        if (fields === unsaved) unsaved = undefined;
      } catch {
        // Don't fall back to an older revision after a failed or lost reply.
        if (fields === unsaved) break;
      }
    }
    saving = undefined;
  }

  async function flush() {
    if (unsaved) await (saving ??= persist());
    return !unsaved;
  }

  return {
    async open(signal: AbortSignal) {
      if (saving) await saving;
      const stored = unsaved ? null : await storage.revealLoginDraft();
      if (signal.aborted) return;
      reviewed = true;
      revision = stored?.revision ?? null;
      return { values: { ...emptyLoginNotes, ...(unsaved ?? stored?.fields) }, saveFailed: !!unsaved };
    },
    change({ email, emailLink, password, totpSecret }: EditableLoginNotes) {
      unsaved = { email, emailLink, password, totpSecret };
      return flush();
    },
    flush,
    async forCompletion() {
      const failed = reviewed && !await flush();
      return { revision: reviewed && !failed ? revision : null, failed };
    },
    detach() {
      reviewed = false;
      revision = null;
    },
  };
}
