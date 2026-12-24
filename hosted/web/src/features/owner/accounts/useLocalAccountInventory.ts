import { useCallback, useMemo, useState } from "react";
import type { AccountSignInMethod } from "@shared/accounts/sign-in/accountSignInMethods";
import { hasPendingCard, useCardRefreshes } from "@shared/accounts/useCardRefreshes";
import { ControlError, inventoryPollMs } from "@/api/control";
import { canUseCredentials } from "@/api/desktopAuthorization";
import { desktopAppearance } from "@/components/desktopAppearance";
import { changeFailure } from "@/features/changeFailure";
import { accountMembershipLimit, changeLocalAccount, changeLocalAccountDisposition, localAccountCardId, readLocalAccounts, selectLocalAccountRoute, setLocalAccountMembership,
  trashLocalAccount, type LocalAccount, type LocalAccountCommand, type LocalAccountTarget,
  type TrashedLocalAccount } from "@/api/accounts/localAccounts";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import type { MessageKey } from "@/i18n/types";
import { useLocale } from "@/i18n/LocaleProvider";
import { useWorkspaceFeedback } from "@/features/app/WorkspaceFeedback";
import { useOwnerInventory } from "../connections/useOwnerInventory";

const writeErrors: Record<string, MessageKey> = {
  local_account_busy: "localAccounts.busy",
  local_account_changed: "localAccounts.changed",
  local_account_route_missing: "localAccounts.changed",
  local_account_route_ambiguous: "localAccounts.routeAmbiguous",
  local_account_route_unverified: "localAccounts.routeUnverified",
  local_automation_route_conflict: "automations.routeConflict",
  local_account_not_ready: "localAccounts.signInRequired",
  local_account_refresh_failed: "localAccounts.refreshFailed",
  local_account_quota_unconfirmed: "accountQuota.refreshFirst",
  local_account_invalid: "ownerProxies.invalidEndpoint",
  local_account_proxy_unavailable: "localAccounts.proxyUnavailable",
  local_account_storage: "localAccounts.storage",
  local_account_missing: "localAccounts.changed",
};

export function useLocalAccountInventory(enabled: boolean, csrf: string, poll = true, serverAccountSupply = false) {
  const { inventory, refreshing, unavailable, readError, busy: editing, refresh, refreshSaved, startWrite, finishWrite } =
    useOwnerInventory(readLocalAccounts, { active: enabled, pollMs: poll ? inventoryPollMs : undefined });
  const { t } = useLocale();
  const { success } = useWorkspaceFeedback();
  const [writeFailure, setWriteFailure] = useState<{ key: MessageKey; cause: unknown }>();
  const [partial, setPartial] = useState(false);
  const { states: probes, start, hasPending } = useCardRefreshes();
  const changing = editing || hasPendingCard(probes);
  // The server catalog describes compatible methods, not where to offer sign-in.
  const credentials = canUseCredentials();
  const signInMethods = desktopAppearance?.integrated === true && credentials ? inventory?.signInMethods : undefined;
  const allowTransfer = !serverAccountSupply && credentials;
  const clearWriteFailure = useCallback(() => { setWriteFailure(undefined); setPartial(false); }, []);

  const mutate = useCallback(async (run: () => Promise<void | false>, probe?: string, applied?: () => number) => {
    if (unavailable || editing) return false;
    // Probes can overlap one another, not policy/credential changes. Each
    // completion invalidates any older read via the normal inventory gate.
    const finishProbe = probe ? start(probe) : undefined;
    if (probe ? !finishProbe : hasPending() || !startWrite()) return false;
    if (!probe || !Array.from(probes).some(([id, state]) => id !== probe && state === "failed")) clearWriteFailure();
    let ok = false;
    try {
      if (await run() === false) return false;
      refreshSaved();
      if (!probe) success(t("feedback.saved"));
      ok = true;
      return true;
    } catch (error) {
      setPartial(!!applied?.());
      if (!redirectOnOwnerUnauthorized(error)) setWriteFailure({ cause: error,
        key: error instanceof ControlError && error.code && Object.hasOwn(writeErrors, error.code)
          ? writeErrors[error.code]! : changeFailure(error, probe ? "localAccounts.refreshFailed" : "localAccounts.changeFailed") });
      refresh();
      return false;
    } finally {
      if (finishProbe) finishProbe(ok);
      else finishWrite();
    }
  }, [unavailable, editing, start, probes, hasPending, startWrite, clearWriteFailure, refreshSaved, refresh, finishWrite, success, t]);

  const actions = useMemo(() => ({
    trash: (account: LocalAccount) => mutate(() => trashLocalAccount(csrf, account)),
    configure: (account: LocalAccountTarget, command: LocalAccountCommand) =>
      mutate(() => changeLocalAccount(csrf, account, command), command.action === "refresh" ? account.id : undefined),
    selectRoute: (account: LocalAccountTarget, method: AccountSignInMethod, connect?: () => void) => mutate(async () => {
      try {
        await selectLocalAccountRoute(csrf, account, method);
      } catch (error) {
        if (!connect || !(error instanceof ControlError) || error.status !== 404 || error.code !== "local_account_route_missing") throw error;
        // Starting sign-in is not a saved route change.
        connect();
        return false;
      }
    }),
    setMembership: (accounts: readonly LocalAccountTarget[], inPool: boolean) => mutate(() => setLocalAccountMembership(csrf, accounts, inPool)),
  }), [csrf, mutate]);
  const canTrash = inventory?.trashed !== undefined;
  const card = useMemo(() => ({
    ...actions, canTrash, credentials, allowTransfer, serverAccountSupply, refreshing, unavailable, changing, editing, clearWriteFailure, probes,
  }), [actions, canTrash, credentials, allowTransfer, serverAccountSupply, refreshing, unavailable, changing, editing, clearWriteFailure, probes]);

  return { ...card, card, inventory, signInMethods, readError, refresh, writeFailed: writeFailure?.key, writeCause: writeFailure?.cause, partial,
    changeTrashSelection: (entries: readonly TrashedLocalAccount[], action: "restore" | "purge", applied: (account: TrashedLocalAccount) => void) => {
      let completed = 0;
      return !entries.length || mutate(async () => {
        for (const account of entries) {
          await changeLocalAccountDisposition(csrf, account.id, { action, trash_id: account.trash_id });
          completed++;
          applied(account);
        }
      }, undefined, () => completed);
    },
    trashSelected: async (accounts: readonly LocalAccount[]) => {
      const moved: string[] = [];
      if (accounts.length && inventory?.trashed !== undefined) await mutate(async () => {
        for (const account of accounts) {
          await trashLocalAccount(csrf, account);
          moved.push(localAccountCardId(account));
        }
      }, undefined, () => moved.length);
      return moved;
    },
    changePoolSelection: async (accounts: readonly LocalAccount[], action: "pause" | "resume" | "park") => {
      const applied: string[] = [];
      if (!accounts.length) return applied;
      await mutate(async () => {
        if (action === "park") {
          for (let start = 0; start < accounts.length; start += accountMembershipLimit) {
            const batch = accounts.slice(start, start + accountMembershipLimit);
            await setLocalAccountMembership(csrf, batch, false);
            applied.push(...batch.map(localAccountCardId));
          }
        } else {
          for (const account of accounts) {
            await changeLocalAccount(csrf, account, { action: "enabled", enabled: action === "resume" });
            applied.push(localAccountCardId(account));
          }
        }
      }, undefined, () => applied.length);
      return applied;
    },
  };
}
