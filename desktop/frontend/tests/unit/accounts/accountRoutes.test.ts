import { describe, expect, test } from "bun:test";
import type { TFunction } from "i18next";
import { accountCardMetadata, accountDisplayPlan, accountMetadataDeadlines, accountMetadataObservation, accountMetadataPresentation, accountResetCreditsSource, accountRouteConnections, expandAccountRouteIds, preferredAccountRouteConnection, visibleAccounts } from "@/features/relay/accountRoutes";
import { accountStatusPresentation } from "@/features/relay/accountStatus";
import type { AccountSummary } from "@/features/relay/api/types";

const t = ((key: string) => key) as TFunction;
const metadataPresentation = (account: AccountSummary, resource: "plan" | "quota", nowMs: number) =>
  accountMetadataPresentation(account, resource, nowMs, t, "en");

const accounts = [
  { id: "codex", routeGroupId: "codex", routeInactive: true },
  { id: "siwc", routeGroupId: "codex", routeInactive: false },
  { id: "separate" },
] as AccountSummary[];

describe("account route inventory", () => {
  test("one card per group without hiding independent legacy accounts", () => {
    expect(visibleAccounts(accounts).map((a) => a.id)).toEqual(["siwc", "separate"]);
    expect(accountRouteConnections(accounts[1]!, accounts).map((a) => a.id)).toEqual(["codex", "siwc"]);
  });
  test("group removal includes the whole group exactly once", () => {
    expect(expandAccountRouteIds(["siwc", "codex", "separate"], accounts)).toEqual(["codex", "siwc", "separate"]);
    expect(expandAccountRouteIds(["removed"], accounts)).toEqual(["removed"]);
  });
  test("an older card resolves its saved methods from the current inventory", () => {
    const outdated = { id: "siwc" } as AccountSummary;
    expect(accountRouteConnections(outdated, accounts).map((a) => a.id)).toEqual(["codex", "siwc"]);
  });
  test("a detached connection cannot regain an old group through a stale card", () => {
    const detached = { ...accounts[1]!, routeGroupId: null, routeInactive: false };
    expect(accountRouteConnections(accounts[1]!, [accounts[0]!, detached])).toEqual([detached]);
  });
});

const emptyQuota: AccountSummary["quota"] = {
  primary: null, secondary: null, updatedAtMs: null, limitReached: false,
  resetCreditsAvailable: null, directBalanceMicroUsd: null, error: null,
};

function accountQuotaSource(account: AccountSummary, accounts: readonly AccountSummary[], nowMs: number) {
  return accountCardMetadata(account, accounts, nowMs).quota;
}

function metadataAccount(id: string, kind: AccountSummary["oauthClientKind"], overrides: Partial<AccountSummary> = {}) {
  return {
    id, oauthClientKind: kind, routeGroupId: "shared", routeInactive: kind !== "siwc",
    linkedMetadataEligible: kind === "codex" || kind === "excel_bps",
    authState: { state: "active" }, secretAvailable: true, quotaRefreshStatus: "updated",
    subscription: { planType: null, activeUntilMs: null, status: "unknown", updatedAtMs: null },
    quota: { ...emptyQuota },
    ...overrides,
  } as AccountSummary;
}

test("a saved method prefers a usable grant over an expired duplicate without hiding either record", () => {
  const expired = metadataAccount("expired", "siwc", { authState: { state: "requires_reauth", reason: "token_rotation_recovery_required" } });
  const active = metadataAccount("active", "siwc");
  const excel = metadataAccount("excel", "excel_bps");
  const connections = [expired, excel, active];
  expect(preferredAccountRouteConnection(connections, "siwc")).toBe(active);
  expect(preferredAccountRouteConnection(connections, "excel_bps")).toBe(excel);
  expect(preferredAccountRouteConnection([expired], "siwc")).toBe(expired);
  expect(connections.map(({ id }) => id)).toEqual(["expired", "excel", "active"]);
});

const primary = { kind: "primary", availableBasisPoints: 7500, explicitlyFull: false, resetAtMs: 5000, windowMinutes: 300, observedAtMs: 1000 } as const;

test("card clocks include inactive reader deadlines, speed-tier resets and quota limits", () => {
  const siwc = metadataAccount("siwc", "siwc");
  const excel = metadataAccount("excel", "excel_bps", {
    subscription: { planType: "plus", activeUntilMs: 1_500_000, status: "active", updatedAtMs: 200 },
    quota: {
      ...emptyQuota, primary, secondary: { ...primary, kind: "secondary", availableBasisPoints: 0, observedAtMs: 1100, resetAtMs: 7000 },
      supplemental: [{ id: "fast", label: "Fast", serviceTier: "fast", window: { ...primary, resetAtMs: 2000 } }],
    },
  });
  const active = metadataAccount("active", "siwc", {
    quotaLimitControls: [{ window: "week", basisPoints: 4_250, confirmedUntilMs: 1_204_000 }],
  });
  const boundaries = accountMetadataDeadlines([siwc, excel, active]);
  expect(boundaries).toEqual(expect.arrayContaining([1_500_000, 5000, 7000, 2000]));
  expect(boundaries).toEqual(expect.arrayContaining([200, 1_200_200, 1000, 5000, 1_201_000, 1_201_100, 1_204_000]));
  expect(accountMetadataDeadlines()).toEqual([]);
});

describe("SIWC linked reset credits", () => {
  const siwc = metadataAccount("siwc", "siwc");
  const bps = metadataAccount("bps", "excel_bps", {
    quota: { ...emptyQuota, resetCreditsAvailable: 2, updatedAtMs: 1000 },
  });

  test("selects a native credit source without quota windows or changing SIWC state", () => {
    const inventory = [siwc, bps];
    const before = structuredClone(inventory);
    expect(accountResetCreditsSource(siwc, inventory)).toBe(bps);
    expect(inventory).toEqual(before);
    expect(siwc.quota.resetCreditsAvailable).toBeNull();
    expect(siwc.routeInactive).toBe(false);
  });

  test("the newest known zero supersedes older positive availability", () => {
    const codex = metadataAccount("codex", "codex", {
      quota: { ...emptyQuota, resetCreditsAvailable: 0, updatedAtMs: 2000 },
    });
    expect(accountResetCreditsSource(siwc, [siwc, bps, codex])).toBe(codex);
    expect(accountResetCreditsSource(codex, [siwc, bps, codex])).toBe(codex);
  });

  test("unknown native availability and SIWC's own copied counts do not grant reset support", () => {
    const copied = { ...siwc, quota: { ...emptyQuota, resetCreditsAvailable: 3 } };
    const unknown = { ...bps, id: "unknown", quota: { ...emptyQuota, updatedAtMs: 3000 } };
    expect(accountResetCreditsSource(copied, [copied, unknown])).toBeNull();
    expect(accountResetCreditsSource(siwc, [siwc, bps, unknown])).toBe(bps);
  });

  test("offers a credit only from an eligible linked source with active auth", () => {
    const unavailable: Partial<AccountSummary>[] = [
      { routeGroupId: "different" }, { linkedMetadataEligible: false },
      { authState: { state: "refreshing" } },
    ];
    for (const override of unavailable) {
      expect(accountResetCreditsSource(siwc, [siwc, { ...bps, ...override }])).toBeNull();
    }
    expect(accountResetCreditsSource(siwc, [bps, { ...siwc, routeGroupId: null }])).toBeNull();
  });
});

describe("SIWC display metadata", () => {
  test("subscription date is a same-plan reference while token expiry stays with its route", () => {
    const siwc = metadataAccount("siwc", "siwc", {
      subscription: { planType: "plus", activeUntilMs: null, status: "active", updatedAtMs: 2000 },
      credentialDiagnostics: { status: "not_expired", expiresAtMs: 3000, hasRefreshToken: true, recovery: "none" },
    });
    const bps = metadataAccount("bps", "excel_bps", {
      subscription: { planType: "chatgptplusplan", activeUntilMs: 9000, status: "active", updatedAtMs: 1000 },
      credentialDiagnostics: { status: "not_expired", expiresAtMs: 6000, hasRefreshToken: true, recovery: "none" },
    });
    expect(accountCardMetadata(siwc, [siwc, bps], 2000).subscription).toBe(bps);
    const codex = { ...siwc, oauthClientKind: "codex" as const };
    expect(accountCardMetadata(codex, [codex, bps], 2000).subscription).toBe(bps);
    const excel = { ...siwc, oauthClientKind: "excel_bps" as const };
    const codexSource = { ...bps, oauthClientKind: "codex" as const };
    expect(accountCardMetadata(excel, [excel, codexSource], 2000).subscription).toBe(codexSource);
    expect(siwc.subscription.activeUntilMs).toBeNull();
    expect(siwc.credentialDiagnostics?.expiresAtMs).toBe(3000);
    for (const donor of [
      { ...bps, routeGroupId: "other" },
      { ...bps, linkedMetadataEligible: false },
      { ...bps, subscription: { ...bps.subscription, planType: "pro" } },
    ]) expect(accountCardMetadata(siwc, [siwc, donor], 2000).subscription).toBe(siwc);
    siwc.subscription.activeUntilMs = 5000;
    expect(accountCardMetadata(siwc, [siwc, bps], 2000).subscription).toBe(siwc);
  });

  test("card references share one donor eligibility check and follow the quota clock", () => {
    const siwc = metadataAccount("siwc", "siwc");
    const codex = metadataAccount("codex", "codex", {
      subscription: { ...siwc.subscription, planType: "chatgptplusplan", activeUntilMs: 9000, updatedAtMs: 1000 },
      quota: { ...emptyQuota, primary: { ...primary, observedAtMs: 1500 } },
    });
    let checks = 0;
    const bps = {
      ...metadataAccount("bps", "excel_bps", {
        subscription: { ...siwc.subscription, planType: "plus", updatedAtMs: 1800 },
        quota: { ...emptyQuota, primary: { ...primary, resetAtMs: 3000 } },
      }),
      get linkedMetadataEligible() { checks += 1; return true; },
    };
    const inventory = [siwc, codex, bps];
    const fresh = accountCardMetadata(siwc, inventory, 2900);
    expect(fresh.plan.source).toBe(bps);
    expect(fresh.quota).toBe(bps);
    expect(fresh.subscription).toBe(codex);
    expect(checks).toBe(1);
    const afterReset = accountCardMetadata(siwc, inventory, 3000);
    expect(afterReset.quota).toBe(codex);
    expect(afterReset.plan.source).toBe(bps);
    expect(afterReset.subscription).toBe(codex);
    expect(checks).toBe(2);
    const needsSignIn = metadataAccount("siwc", "siwc", { authState: { state: "requires_reauth" } });
    expect(accountCardMetadata(needsSignIn, [needsSignIn, codex, bps], 3000))
      .toEqual({ plan: { source: needsSignIn, planType: null }, quota: needsSignIn, subscription: needsSignIn });
    expect(checks).toBe(2);
  });

  test("prefers fresh Codex or BPS quota over a newer failed observation", () => {
    const siwc = metadataAccount("siwc", "siwc");
    const codex = metadataAccount("codex", "codex", {
      quota: { ...emptyQuota, primary, updatedAtMs: 1000 },
    });
    const bps = metadataAccount("bps", "excel_bps", {
      quota: { ...emptyQuota, primary: { ...primary, observedAtMs: 1500 }, updatedAtMs: 1500 },
      quotaRefreshStatus: "failed",
    });
    expect(accountQuotaSource(siwc, [siwc, codex, bps], 2000)).toBe(codex);
    bps.quotaRefreshStatus = "updated";
    expect(accountQuotaSource(siwc, [siwc, codex, bps], 2000)).toBe(bps);
    bps.subscription.activeUntilMs = 1800;
    expect(accountQuotaSource(siwc, [siwc, codex, bps], 2000)).toBe(codex);
  });

  test("shows the server-selected reader while its limit control is confirmed", () => {
    const siwc = metadataAccount("siwc", "siwc", {
      quotaLimitSourceAccountId: "codex",
      quotaLimitControls: [{ window: "five_hours", slot: "primary", basisPoints: 10_000, confirmedUntilMs: 2500 }],
    });
    const codex = metadataAccount("codex", "codex", { quota: { ...emptyQuota, primary } });
    const bps = metadataAccount("bps", "excel_bps", { quota: { ...emptyQuota, primary } });
    expect(accountCardMetadata(siwc, [siwc, codex, bps], 2000).quota).toBe(codex);
    expect(accountCardMetadata(siwc, [siwc, codex, bps], 2500).quota).toBe(bps);
    expect(accountQuotaSource(siwc, [siwc, { ...codex, quota: emptyQuota }, bps], 2000)).toBe(bps);
    expect(accountCardMetadata(siwc, [siwc, bps], 2000).quota).toBe(bps);
    codex.credentialDiagnostics = { status: "not_expired", expiresAtMs: 2200, hasRefreshToken: false, recovery: "none" };
    expect(accountMetadataDeadlines([codex])).toContain(2200);
    expect(accountQuotaSource(siwc, [siwc, codex, bps], 2199)).toBe(codex);
    expect(accountQuotaSource(siwc, [siwc, codex, bps], 2200)).toBe(bps);
  });

  test("uses only an explicitly grouped connection without mutating dispatch or quota evidence", () => {
    const siwc = metadataAccount("siwc", "siwc");
    const codex = metadataAccount("codex", "codex", {
      subscription: { planType: "plus", activeUntilMs: 9000, status: "active", updatedAtMs: 1000 },
      quota: { ...siwc.quota, primary, updatedAtMs: 1000 },
    });
    const before = structuredClone([siwc, codex]);
    const display = accountCardMetadata(siwc, [siwc, codex], 2000);
    expect(display.plan).toEqual({ source: codex, planType: "plus" });
    expect(display.quota).toBe(codex);
    expect([siwc, codex]).toEqual(before);
    expect(siwc.subscription.planType).toBeNull();
    expect(siwc.quota.primary).toBeNull();
    expect(siwc.routeInactive).toBe(false);
  });

  test("keeps SIWC's own plan and exhausted quota authoritative", () => {
    const siwc = metadataAccount("siwc", "siwc", {
      subscription: { planType: "free", activeUntilMs: null, status: "active", updatedAtMs: 1 },
      quota: { ...emptyQuota, primary: { ...primary, availableBasisPoints: 0 }, updatedAtMs: 1 },
    });
    const codex = metadataAccount("codex", "codex", {
      subscription: { ...siwc.subscription, planType: "plus", updatedAtMs: 2000 },
      quota: { ...siwc.quota, primary: { ...primary, observedAtMs: 2000 }, updatedAtMs: 2000 },
    });
    const display = accountCardMetadata(siwc, [siwc, codex], 2000);
    expect(display.plan).toEqual({ source: siwc, planType: "free" });
    expect(display.quota).toBe(siwc);
  });

  test("chooses the newest plan and complete quota snapshot independently without adding windows", () => {
    const siwc = metadataAccount("siwc", "siwc");
    const codex = metadataAccount("codex", "codex", {
      subscription: { ...siwc.subscription, planType: "plus", updatedAtMs: 1000 },
      quota: { ...siwc.quota, primary: { ...primary, observedAtMs: 2000 }, updatedAtMs: 2000 },
    });
    const excel = metadataAccount("excel", "excel_bps", {
      subscription: { ...siwc.subscription, planType: "pro", updatedAtMs: 3000 },
      quota: { ...siwc.quota, secondary: { ...primary, kind: "secondary", resetAtMs: 2500 }, updatedAtMs: 1000 },
    });
    const display = accountCardMetadata(siwc, [excel, siwc, codex], 3000);
    expect(display.plan).toEqual({ source: excel, planType: "pro" });
    expect(display.quota).toBe(codex);
    expect(display.quota.quota.secondary).toBeNull();
    expect(accountQuotaSource(siwc, [siwc, excel], 3000)).toBe(excel);
  });

  test("an unknown plan can fall back without borrowing native quota on a Codex route", () => {
    const codex = metadataAccount("codex", "codex");
    const bps = metadataAccount("bps", "excel_bps", {
      subscription: { ...codex.subscription, planType: "plus", updatedAtMs: 1800 },
      quota: { ...emptyQuota, primary },
    });
    for (const planType of [null, "", " UnKnOwN "]) {
      const selected = { ...codex, subscription: { ...codex.subscription, planType } };
      const inventory = [selected, bps];
      expect(accountDisplayPlan(selected, inventory)).toEqual({ source: bps, planType: "plus" });
      expect(accountCardMetadata(selected, inventory, 2000).quota).toBe(selected);
    }
    for (const unavailable of [
      { ...bps, subscription: { ...bps.subscription, planType: "unknown" } },
      { ...bps, linkedMetadataEligible: false },
    ]) expect(accountDisplayPlan(codex, [codex, unavailable])).toEqual({ source: codex, planType: null });
  });

  test("fresh BPS supplies quota before a newer Codex reading, including for a reset-only SIWC window", () => {
    const siwc = metadataAccount("siwc", "siwc", {
      quota: { ...emptyQuota, primary: { ...primary, availableBasisPoints: null } },
    });
    const codex = metadataAccount("codex", "codex", {
      quota: { ...emptyQuota, primary: { ...primary, observedAtMs: 1800 } },
    });
    const bps = metadataAccount("bps", "excel_bps", { quota: { ...emptyQuota, primary } });
    expect(accountQuotaSource(siwc, [siwc, codex, bps], 2000)).toBe(bps);
    bps.quota.primary = { ...primary, resetAtMs: 1500 };
    bps.quota.secondary = { ...primary, kind: "secondary", availableBasisPoints: 0, resetAtMs: 9000 };
    expect(accountQuotaSource(siwc, [siwc, codex, bps], 2000)).toBe(bps);
    bps.linkedMetadataEligible = false;
    expect(accountQuotaSource(siwc, [siwc, codex, bps], 2000)).toBe(codex);
  });

  test("requires an explicit group and affirmative Desktop metadata evidence", () => {
    const siwc = metadataAccount("siwc", "siwc");
    const source = metadataAccount("codex", "codex", {
      subscription: { ...siwc.subscription, planType: "plus" }, quota: { ...siwc.quota, primary },
    });
    const unprojected = { ...source };
    delete unprojected.linkedMetadataEligible;
    for (const donor of [
      { ...source, routeGroupId: "other" },
      { ...source, routeGroupId: null },
      { ...source, linkedMetadataEligible: false },
      unprojected,
    ]) {
      const display = accountCardMetadata(siwc, [siwc, donor], 2000);
      expect(display.plan).toEqual({ source: siwc, planType: null });
      expect(display.quota).toBe(siwc);
    }
    const ungrouped = { ...siwc, routeGroupId: null };
    expect(accountDisplayPlan(ungrouped, [ungrouped, source])).toEqual({ source: ungrouped, planType: null });
    expect(accountQuotaSource(ungrouped, [ungrouped, source], 2000)).toBe(ungrouped);
  });

  test("fills only missing metadata and leaves other issuing clients unchanged", () => {
    const codex = metadataAccount("codex", "codex", { quota: { ...emptyQuota, primary, updatedAtMs: 1000 } });
    const siwc = metadataAccount("siwc", "siwc", { subscription: { ...codex.subscription, planType: "pro" } });
    const display = accountCardMetadata(siwc, [siwc, codex], 2000);
    expect(display.plan).toEqual({ source: siwc, planType: "pro" });
    expect(display.quota).toBe(codex);
    expect(accountQuotaSource(codex, [siwc, codex], 2000)).toBe(codex);
    expect(accountQuotaSource(siwc, [siwc], 2000)).toBe(siwc);
  });

  test("linked counters do not replace a SIWC limit or its own quota counters", () => {
    const siwc = metadataAccount("siwc", "siwc", {
      enabled: true, quota: { ...emptyQuota, limitReached: true },
      operationalStatus: "quotaWait", routingBlockReason: "quota_exhausted",
    });
    const source = metadataAccount("codex", "codex", { quota: { ...emptyQuota, primary } });
    expect(accountQuotaSource(siwc, [siwc, source], 2000)).toBe(source);
    expect(accountStatusPresentation(siwc).status).toBe("quotaWait");
    siwc.quota.primary = { ...primary, availableBasisPoints: 0 };
    expect(accountQuotaSource(siwc, [siwc, source], 2000)).toBe(siwc);
  });

  test("does not turn a Fast-only signal or provider balance into shared quota windows", () => {
    const siwc = metadataAccount("siwc", "siwc");
    const source = metadataAccount("codex", "codex", {
      quota: { ...emptyQuota, updatedAtMs: 9000, availableCreditsMicroUnits: 1_000_000,
        supplemental: [{ id: "fast", label: "Fast", serviceTier: "fast", window: primary }] },
    });
    expect(accountQuotaSource(siwc, [siwc, source], 2000)).toBe(siwc);
    source.quota.supplemental = [{ id: "review", label: "Code review", window: primary }];
    expect(accountQuotaSource(siwc, [siwc, source], 2000)).toBe(source);
  });

  test("selected-route recovery and reauthentication cannot use donor metadata or refresh", () => {
    const donor = metadataAccount("codex", "codex", { quota: { ...emptyQuota, primary } });
    for (const overrides of [{ recoveryRequired: true }, { authState: { state: "requires_reauth" } }]) {
      const siwc = metadataAccount("siwc", "siwc", overrides);
      expect(accountQuotaSource(siwc, [siwc, donor], 2000)).toBe(siwc);
    }
  });

  test("quota source selection follows window observations, not unrelated snapshot updates", () => {
    const siwc = metadataAccount("siwc", "siwc");
    const old = metadataAccount("codex", "codex", { quota: { ...emptyQuota, primary, updatedAtMs: 9000 } });
    const newer = metadataAccount("excel", "excel_bps", { quota: { ...emptyQuota, primary: { ...primary, observedAtMs: 2000 }, updatedAtMs: 2000 } });
    expect(accountQuotaSource(siwc, [siwc, old, newer], 3000)).toBe(newer);
    expect(accountMetadataObservation(old, "quota").observedAtMs).toBe(1000);
  });
});

describe("linked metadata observation freshness", () => {
  const observed = 1_000_000;
  const source = metadataAccount("codex", "codex", {
    subscription: { planType: "plus", activeUntilMs: null, status: "active", updatedAtMs: observed },
    quota: { ...emptyQuota, primary: { ...primary, resetAtMs: null, observedAtMs: observed }, updatedAtMs: observed },
    refreshState: { quota: "fresh", models: "fresh" },
  });
  test("expires locally at twenty minutes without polling", () => {
    for (const resource of ["plan", "quota"] as const) {
      const deadline = accountMetadataObservation(source, resource).staleAtMs!;
      expect(deadline).toBe(observed + 20 * 60_000);
      expect(metadataPresentation(source, resource, deadline - 1).stale).toBe(false);
      expect(metadataPresentation(source, resource, deadline).stale).toBe(true);
    }
  });
  test("reset and subscription expiry take precedence over the age bound", () => {
    const expiring = { ...source,
      subscription: { ...source.subscription, activeUntilMs: observed + 500 },
      quota: { ...source.quota, primary: { ...source.quota.primary!, resetAtMs: observed + 300 } },
    };
    expect(accountMetadataObservation(expiring, "quota").staleAtMs).toBe(observed + 300);
    expect(metadataPresentation(expiring, "quota", observed + 300).stale).toBe(true);
    expect(metadataPresentation(expiring, "plan", observed + 500).stale).toBe(true);
  });
  test("missing, future, and invalid observation times never claim freshness", () => {
    for (const time of [null, 0, NaN, Infinity, 9e15, observed + 1]) {
      const invalid = { ...source, subscription: { ...source.subscription, updatedAtMs: time } };
      expect(metadataPresentation(invalid, "plan", observed).stale).toBe(true);
    }
    const unknown = { ...source, quota: { ...source.quota, primary: { ...source.quota.primary!, observedAtMs: 0 } } };
    expect(accountMetadataObservation(unknown, "quota").observedAtMs).toBeNull();
    expect(metadataPresentation(unknown, "quota", observed).stale).toBe(true);
    const futureWindow = { ...source, quota: { ...source.quota,
      secondary: { ...source.quota.primary!, kind: "secondary" as const, observedAtMs: observed + 1 },
    } };
    expect(accountMetadataObservation(futureWindow, "quota").observedAtMs).toBe(observed);
    expect(metadataPresentation(futureWindow, "quota", observed).stale).toBe(true);
  });
  test("the oldest displayed window controls freshness, not a newer snapshot or Fast window", () => {
    const mixed = { ...source, quota: { ...source.quota, updatedAtMs: observed + 5_000,
      secondary: { ...source.quota.primary!, kind: "secondary" as const, observedAtMs: 1 },
      supplemental: [{ id: "fast", label: "Fast", serviceTier: "fast" as const, window: { ...primary, observedAtMs: 0 } }],
    } };
    expect(accountMetadataObservation(mixed, "quota").observedAtMs).toBe(1);
    expect(metadataPresentation(mixed, "quota", observed + 20 * 60_000).stale).toBe(true);
    expect(metadataPresentation({ ...mixed, quota: { ...mixed.quota, secondary: null } }, "quota", observed).stale).toBe(false);
  });
  test("failed or stale backend evidence stays stale even with recent timestamps", () => {
    expect(metadataPresentation({ ...source, quotaRefreshStatus: "failed" }, "quota", observed).stale).toBe(true);
    expect(metadataPresentation({ ...source, refreshState: { models: "fresh", quota: "stale" } }, "quota", observed).stale).toBe(true);
    expect(metadataPresentation({ ...source, refreshState: { models: "fresh", quota: "unknown" } }, "quota", observed).stale).toBe(true);
  });
});

describe("linked quota presentation", () => {
  const now = 1_000_000;
  const source = metadataAccount("codex", "codex", {
    quota: { ...emptyQuota, primary: { ...primary, resetAtMs: now + 60_000, observedAtMs: now },
      secondary: { ...primary, kind: "secondary", windowMinutes: 10_080,
        availableBasisPoints: 0, resetAtMs: now + 86_400_000, observedAtMs: now }, updatedAtMs: now },
    refreshState: { quota: "fresh", models: "fresh" },
  });
  const quotaPresentation = (account = source, at = now) => metadataPresentation(account, "quota", at);

  test("fresh weekly exhaustion describes the reader without mutating SIWC", () => {
    const siwc = metadataAccount("siwc", "siwc", { enabled: true, operationalStatus: "rotation" });
    const inventory = [siwc, source];
    const before = structuredClone(inventory);
    expect(accountQuotaSource(siwc, inventory, now)).toBe(source);
    expect(quotaPresentation().hint).toContain("accounts.linkedQuotaStatus.weekly_exhausted");
    expect(inventory).toEqual(before);
    expect(siwc.quota.limitReached).toBe(false);
    expect(siwc.operationalStatus).toBe("rotation");
    expect(accountStatusPresentation(siwc).tone).toBe("ready");
  });

  test("stale linked evidence does not change the selected route's status", () => {
    const siwc = metadataAccount("siwc", "siwc", { enabled: true, operationalStatus: "rotation" });
    expect(quotaPresentation(source, now + 60_000).stale).toBe(true);
    expect(accountStatusPresentation(siwc).tone).toBe("ready");
    expect(accountStatusPresentation({ ...siwc, enabled: false }).tone).toBe("disabled");
    expect(accountStatusPresentation({ ...siwc, authState: { state: "requires_reauth" } }).tone).toBe("error");
  });

  test("stale, failed, future and expired zeroes are not current exhaustion", () => {
    for (const presentation of [
      quotaPresentation(source, now + 20 * 60_000),
      quotaPresentation(source, now + 60_000),
      quotaPresentation(source, now - 1),
      quotaPresentation({ ...source, quotaRefreshStatus: "failed" }),
      quotaPresentation({ ...source, refreshState: { quota: "stale", models: "fresh" } }),
    ]) {
      expect(presentation.stale).toBe(true);
      expect(presentation.hint).toContain("accounts.routeMetadataStale");
      expect(presentation.hint).not.toContain("accounts.linkedQuotaStatus");
    }
  });

  test("an exhausted short window or reported limit keeps a generic label", () => {
    const short = { ...source, quota: { ...source.quota, secondary: null,
      primary: { ...source.quota.primary!, availableBasisPoints: 0 } } };
    const reported = { ...source, quota: { ...source.quota, secondary: null, limitReached: true } };
    for (const account of [short, reported]) {
      expect(quotaPresentation(account).hint).toContain("accounts.linkedQuotaStatus.exhausted");
    }
  });

  test("unknown, supplemental and rounded-down values do not exhaust ordinary quota", () => {
    for (const remaining of [null, 1, 49, 1000]) {
      const quota = { ...source.quota, secondary: { ...source.quota.secondary!, availableBasisPoints: remaining } };
      expect(quotaPresentation({ ...source, quota }).hint).not.toContain("accounts.linkedQuotaStatus");
    }
    const quota = { ...source.quota, secondary: null,
      supplemental: [{ id: "review", label: "Code review", window: { ...source.quota.primary!, availableBasisPoints: 0 } }] };
    expect(quotaPresentation({ ...source, quota }).hint).not.toContain("accounts.linkedQuotaStatus");
  });
});
