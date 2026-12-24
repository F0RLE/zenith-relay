import { describe, expect, test } from "bun:test";
import { emptyLoginNotes, loginNotePatch, type EditableLoginNotes } from "@shared/accounts/sign-in/loginNotes";
import { createSignInNotesDraft, editedLoginNotes, loginDraftFromDetails } from "@/features/relay/accountLoginDraft";

describe("account login draft", () => {
  const saved = {
    email: "person@example.test",
    emailLink: "https://mail.example.test/key?orderNo=fixture",
    phone: "950000000",
    password: "synthetic-password",
    totpSecret: "GEZDGNBVGY3TQOJQ",
  };

  test("loads only note fields and converts nulls to empty strings", () => {
    expect(loginDraftFromDetails({
      accountId: "account-1",
      email: null,
      emailLink: null,
      phone: saved.phone,
      password: null,
      totpSecret: null,
      totpCode: null,
      totpExpiresAtMs: null,
    })).toEqual({ ...emptyLoginNotes, phone: saved.phone });
  });

  test("writes on input, coalesces queued changes and waits for the latest revision before completion", async () => {
    const writes: EditableLoginNotes[] = [];
    let release!: () => void;
    const first = new Promise<void>(resolve => { release = resolve; });
    const draft = createSignInNotesDraft({
      revealLoginDraft: async () => null,
      saveLoginDraft: async fields => {
        writes.push(fields);
        if (writes.length === 1) await first;
        return `revision-${writes.length}`;
      },
    });
    await draft.open(new AbortController().signal);
    void draft.change(saved);
    void draft.change({ ...saved, password: "intermediate" });
    void draft.change({ ...saved, password: "latest" });
    const completion = draft.forCompletion();
    expect(writes).toEqual([{ email: saved.email, emailLink: saved.emailLink, password: saved.password, totpSecret: saved.totpSecret }]);
    release();
    expect(await completion).toEqual({ revision: "revision-2", failed: false });
    expect(writes.map(write => write.password)).toEqual([saved.password, "latest"]);
    draft.detach();
    expect(await draft.forCompletion()).toEqual({ revision: null, failed: false });
  });

  test("failed writes keep edits for retry without attaching stale values or overwriting a cleared field", async () => {
    let fail = true;
    const draft = createSignInNotesDraft({
      revealLoginDraft: async () => ({ fields: saved, revision: "old" }),
      saveLoginDraft: async fields => {
        if (fail) throw new Error("write failed");
        return fields.password ? "new" : null;
      },
    });
    const { signal } = new AbortController();
    await draft.open(signal);
    expect(await draft.change(emptyLoginNotes)).toBe(false);
    expect(await draft.forCompletion()).toEqual({ revision: null, failed: true });
    draft.detach();
    expect(await draft.open(signal)).toEqual({ values: emptyLoginNotes, saveFailed: true });
    fail = false;
    expect(await draft.forCompletion()).toEqual({ revision: null, failed: false });
  });

  test("a late read from an unmounted panel cannot attach an unseen draft", async () => {
    const draft = createSignInNotesDraft({
      revealLoginDraft: async () => ({ fields: saved, revision: "stored" }),
      saveLoginDraft: async () => null,
    });
    const controller = new AbortController();
    const opening = draft.open(controller.signal);
    controller.abort();
    expect(await opening).toBeUndefined();
    expect(await draft.forCompletion()).toEqual({ revision: null, failed: false });
  });

  test("closing notes does not replace stored values that were not edited", () => {
    expect(editedLoginNotes(saved, {})).toBeNull();
    expect(editedLoginNotes(saved, { email: saved.email })).toBeNull();
    const email = "other@example.test";
    expect(editedLoginNotes(saved, { email })).toEqual({ ...saved, email });
  });

  test("an explicit edit can clear a field without clearing the stored phone", () => {
    expect(editedLoginNotes(saved, { password: "" })).toEqual({ ...saved, password: "" });
    expect(loginNotePatch(saved, { ...saved, emailLink: "" })).toEqual({ emailLink: "" });
  });

  test("retries a reverted field after a lost response without sending the phone", () => {
    const draft = { ...saved, phone: "" };
    expect(loginNotePatch(saved, draft, { unconfirmed: { password: "" } })).toEqual({ password: saved.password });
  });
});
