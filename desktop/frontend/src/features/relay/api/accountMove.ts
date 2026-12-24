import { accountMoveError } from "@shared/accounts/transfer/accountMove";
import { invoke } from "./commands";

export type AccountMoveTarget = { origin: string; workspace: string };
export type AccountMoveStatus = { target: AccountMoveTarget | null; pending: AccountMoveTarget | null };

export function accountMoveStatus() {
  return invoke<AccountMoveStatus>("local_account_move_status");
}

export async function moveAccounts(target: AccountMoveTarget, ids: string[]) {
  try {
    await invoke<void>("move_local_accounts", { target, ids });
  } catch (cause) {
    throw { code: accountMoveError(cause) };
  }
}
