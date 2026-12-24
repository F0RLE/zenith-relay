import type { AccountMoveError } from "@shared/accounts/transfer/accountMove";
import shared from "@shared/i18n/en.json" with { type: "json" };
import en from "./messages/en.json" with { type: "json" };

export const moveErrorLabels = {
  account_move_busy: "accountMove.error.busy",
  account_move_conflict: "accountMove.error.conflict",
  account_move_invalid: "accountMove.error.invalid",
  account_move_pending: "accountMove.error.pending",
  account_move_storage: "accountMove.error.storage",
  account_move_unavailable: "accountMove.error.unavailable",
  account_move_unsupported: "accountMove.error.unsupported",
} as const satisfies Record<AccountMoveError, string>;

type SharedKey = `automations.${keyof typeof shared.automations}` | `poolHealth.${keyof typeof shared.poolHealth}`
  | (typeof moveErrorLabels)[keyof typeof shared.moveErrors];

/** Hosted uses flat keys. A language may share just one section. */
export function sharedMessages(pack: typeof shared): Record<SharedKey, string>;
export function sharedMessages(pack: Partial<typeof shared>): Partial<Record<SharedKey, string>>;
export function sharedMessages({ automations, moveErrors, poolHealth }: Partial<typeof shared>) {
  return Object.fromEntries([
    ...Object.entries(automations ?? {}).map(([key, text]) => [`automations.${key}`, text]),
    ...Object.entries(poolHealth ?? {}).map(([key, text]) => [`poolHealth.${key}`, text]),
    ...Object.entries(moveErrors ?? {}).map(([code, text]) => [moveErrorLabels[code as keyof typeof moveErrorLabels], text]),
  ]);
}

export const english = { ...en, ...sharedMessages(shared) };
