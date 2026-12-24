export const editableLoginFields = ["email", "emailLink", "password", "totpSecret"] as const;
export type LoginNoteField = typeof editableLoginFields[number];
export type EditableLoginNotes = Record<LoginNoteField, string>;
export type LoginNotePatch = Partial<EditableLoginNotes>;

// Existing records and full-record writes still carry the original phone number.
export type AccountLoginValues = EditableLoginNotes & { phone: string };
export const emptyLoginNotes: AccountLoginValues = { email: "", emailLink: "", password: "", phone: "", totpSecret: "" };

type PatchOptions = {
  dirty?: ReadonlySet<LoginNoteField>;
  unconfirmed?: LoginNotePatch | undefined;
};

export function loginNotePatch(
  saved: AccountLoginValues,
  draft: AccountLoginValues,
  { dirty, unconfirmed }: PatchOptions = {},
): LoginNotePatch {
  const patch: LoginNotePatch = {};
  for (const field of editableLoginFields) {
    if (dirty && !dirty.has(field)) continue;
    // After a lost response, even reverting to the saved value needs a write.
    if (saved[field] !== draft[field] || unconfirmed?.[field] !== undefined) {
      patch[field] = draft[field];
    }
  }
  return patch;
}
