import { useEffect, useState } from "react";
import { readControlOnce } from "@/api/control";
import { readLocalAccountIdentities, type LocalAccount } from "@/api/accounts/localAccounts";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";

type IdentityRead = {
  csrf: string;
  targets: string;
  entries: Awaited<ReturnType<typeof readLocalAccountIdentities>>;
};

export function useLocalAccountIdentities(csrf: string | undefined, accounts: readonly LocalAccount[] | undefined) {
  const [revealedFor, setRevealedFor] = useState<string>();
  const [failedFor, setFailedFor] = useState<string>();
  const [read, setRead] = useState<IdentityRead>();
  const visible = csrf !== undefined && revealedFor === csrf;
  const targets = visible ? accounts?.filter(account => account.identity_available)
    .map(({ id, revision }) => `${id}:${revision}`).sort().join(",") : undefined;
  const current = targets && read?.csrf === csrf ? read : undefined;

  useEffect(() => {
    if (!csrf || !targets) return;
    const ids = targets.split(",").map(target => target.split(":")[0]!);
    return readControlOnce(signal => readLocalAccountIdentities(csrf, ids, signal),
      entries => setRead({ csrf, targets, entries }), error => {
        setRead(undefined);
        setRevealedFor(undefined);
        if (!redirectOnOwnerUnauthorized(error)) setFailedFor(csrf);
      });
  }, [csrf, targets]);

  return {
    visible,
    available: !!accounts,
    busy: !!targets && current?.targets !== targets,
    failed: csrf !== undefined && failedFor === csrf,
    toggle() {
      setFailedFor(undefined);
      setRead(undefined);
      setRevealedFor(visible ? undefined : csrf);
    },
    name(account: LocalAccount) {
      const entry = account.identity_available && current ? current.entries.get(account.id) : undefined;
      return entry?.revision === account.revision ? entry.identity : account.label;
    },
  };
}

export type LocalAccountIdentities = ReturnType<typeof useLocalAccountIdentities>;
