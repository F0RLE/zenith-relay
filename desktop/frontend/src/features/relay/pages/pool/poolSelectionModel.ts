import type { AccountSummary } from "@/features/relay/api/types";
import { accountQuotaRefreshState } from "@/features/relay/accountStatus";
import type { PoolMember } from "@/features/relay/poolHelpers";

export function poolRefreshTargets(members: readonly PoolMember[]) {
  const accountIds = new Set<string>();
  const sourceIds: string[] = [];
  const canRefresh = (account: AccountSummary) => account.enabled && account.secretAvailable
    && !account.recoveryRequired && !account.draining
    && !["requires_reauth", "refreshing"].includes(accountQuotaRefreshState(account));
  for (const member of members) {
    if (member.kind === "source") {
      if (member.secretAvailable) sourceIds.push(member.id);
    } else if (canRefresh(member)) {
      accountIds.add(member.id);
    }
  }
  return { accountIds: [...accountIds], sourceIds };
}
