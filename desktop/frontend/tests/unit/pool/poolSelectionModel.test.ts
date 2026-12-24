import { describe, expect, test } from "bun:test";
import type { AccountSummary } from "@/features/relay/api/types";
import type { PoolMember } from "@/features/relay/poolHelpers";
import { poolRefreshTargets } from "@/features/relay/pages/pool/poolSelectionModel";
import { retainSelectedIds, setSelectionInScope, toggle } from "@shared/collections/collectionHelpers";
import { poolMemberKey } from "@shared/pool/poolRotation";

const account = (id: string, overrides: Partial<AccountSummary> = {}): AccountSummary => ({
  id, enabled: true, secretAvailable: true, oauthClientKind: "excel_bps", inPool: true,
  authState: { state: "active" }, quotaRefreshStatus: "updated",
  subscription: { planType: null, activeUntilMs: null, status: "unknown", updatedAtMs: null },
  quota: { primary: null, secondary: null, updatedAtMs: null, limitReached: false,
    resetCreditsAvailable: null, directBalanceMicroUsd: null, error: null },
  ...overrides,
} as AccountSummary);
const asMember = (account: AccountSummary): PoolMember => ({ ...account, kind: "account" });
const source = (id: string, secretAvailable = true): PoolMember => ({
  kind: "source", id, secretAvailable,
} as PoolMember);

describe("pool selection", () => {
  test("account and source IDs cannot collide or duplicate on select all", () => {
    const api = source("same");
    const keys = [poolMemberKey(asMember(account("same"))), poolMemberKey(api)];
    expect(keys).toEqual(["account:same", "source:same"]);
    expect(setSelectionInScope([keys[0]!], keys, true)).toEqual(keys);
    expect(toggle(keys, keys[0]!)).toEqual([keys[1]!]);
    expect(retainSelectedIds(keys, [api], poolMemberKey)).toEqual([keys[1]!]);
    expect(setSelectionInScope(keys, keys, false)).toEqual([]);
  });

  test("refresh targets only selected eligible members", () => {
    const selected = account("selected");
    const others = [account("unselected"), account("disabled", { enabled: false }),
      account("draining", { draining: true }), account("recovery", { recoveryRequired: true }),
      account("missing-secret", { secretAvailable: false }), account("reauth", { quotaRefreshStatus: "requires_reauth" }),
      account("refreshing", { quotaRefreshStatus: "refreshing" })];
    expect(poolRefreshTargets([asMember(selected), ...others.slice(1).map(asMember), source("api"), source("no-key", false)]))
      .toEqual({ accountIds: ["selected"], sourceIds: ["api"] });
  });

  test("passes the selected SIWC identity once even when a different reader is displayed", () => {
    const siwc = account("siwc", {
      oauthClientKind: "siwc", routeGroupId: "group", quotaLimitSourceAccountId: "reader",
    });
    expect(poolRefreshTargets([asMember(siwc), asMember(siwc)]))
      .toEqual({ accountIds: ["siwc"], sourceIds: [] });
  });
});
