export const accountMoveLimit = 32;

/** Native handoff expands every visible card into its saved connections. */
export function accountMoveTooLarge<T>(cards: readonly T[], connections: (card: T) => number) {
  let count = 0;
  for (const card of cards) {
    count += connections(card);
    if (count > accountMoveLimit) return true;
  }
  return false;
}

export const accountMoveErrors = [
  "account_move_busy",
  "account_move_conflict",
  "account_move_invalid",
  "account_move_pending",
  "account_move_storage",
  "account_move_unavailable",
  "account_move_unsupported",
] as const;
export type AccountMoveError = typeof accountMoveErrors[number];

export function accountMoveError(value: unknown): AccountMoveError {
  return accountMoveErrors.find(code => code === value) ?? "account_move_unavailable";
}
