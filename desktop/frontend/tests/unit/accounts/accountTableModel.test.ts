import { describe, expect, test } from "bun:test";
import type { AccountSummary } from "@/features/relay/api/types";
import { accountPlanCounts, accountPlanOptions, accountPlanRows } from "@/features/relay/accountPlanModel";
import { visibleAccounts } from "@/features/relay/accountRoutes";
import {
  accountCounts,
  accountSelectionState,
  activeAccountPlan,
  filterAndSortAccountRows,
} from "@/features/relay/pages/connections/accountTableModel";

const account = (id: string, overrides: Partial<AccountSummary> = {}): AccountSummary => ({
  id,
  label: id,
  identityHint: id,
  enabled: true,
  inPool: true,
  draining: false,
  authState: { state: "ready" },
  health: "ready",
  operationalStatus: "rotation",
  models: ["gpt-5.4"],
  allowedModels: [],
  excludedModels: [],
  priority: 1,
  weight: 1,
  apiEquivalent: { microUsd: 0, unpricedTokens: 0 },
  subscription: { planType: "plus", activeUntilMs: null, status: "active", updatedAtMs: null },
  quota: {},
  quotaRefreshStatus: "updated",
  secretAvailable: true,
  lastErrorCode: null,
  ...overrides,
});

const table = (accounts: AccountSummary[]) => accountPlanRows(visibleAccounts(accounts), accounts, "Unknown");

describe("account table model", () => {
  test("error filtering intersects the plan and ignores stale failures", () => {
    const rows = table([
      account("failed", { lastErrorCode: "models_forbidden" }),
      account("stale", { lastErrorCode: "quota_transport" }),
      account("other", { subscription: { ...account("other").subscription, planType: "free" }, lastErrorCode: "models_forbidden" }),
    ]);
    expect(filterAndSortAccountRows(rows, "", "plus", "all", false, new Map(), "all", true)).toEqual([rows[0]]);
    expect(filterAndSortAccountRows(rows, "", "all", "all", false, new Map(), "all", true)).toHaveLength(2);
    expect(activeAccountPlan("errors", accountPlanOptions(rows))).toBe("all");
  });

  const siwc = account("siwc", {
    oauthClientKind: "siwc",
    routeGroupId: "shared",
    subscription: { planType: null, activeUntilMs: null, status: "unknown", updatedAtMs: null },
  });

  test.each(["codex", "excel_bps"] as const)("%s plan classifies SIWC without counting the linked connection twice", (oauthClientKind) => {
    const donor = account("reader", { oauthClientKind, routeGroupId: "shared", routeInactive: true, linkedMetadataEligible: true });
    const standalone = { ...siwc, id: "standalone", routeGroupId: null };
    const rows = table([standalone, siwc, donor]);
    expect(accountPlanOptions(rows)).toMatchObject([{ id: "plus", count: 1 }, { id: "unknown", count: 1 }]);
    expect(filterAndSortAccountRows(rows, "plus", "plus", "all", true, new Map(), "siwc")).toEqual([rows[1]]);
    expect(filterAndSortAccountRows(rows, "", "plus", "all", true, new Map(), oauthClientKind)).toEqual([]);
    expect(filterAndSortAccountRows(rows, "", "unknown", "all", false, new Map())).toEqual([rows[0]]);
    expect(siwc.subscription.planType).toBeNull();
  });

  test("ignores missing or unusable linked plans and preserves an explicit Free plan", () => {
    const reader = account("reader", { oauthClientKind: "codex", routeGroupId: "shared", routeInactive: true, linkedMetadataEligible: true });
    for (const donor of [
      { ...reader, routeGroupId: "different", identityHint: siwc.identityHint },
      { ...reader, linkedMetadataEligible: false },
      { ...reader, subscription: { ...reader.subscription, planType: null } },
    ]) expect(accountPlanOptions(table([siwc, donor]))).toMatchObject([{ id: "unknown", count: 1 }]);
    const free = { ...siwc, subscription: { ...siwc.subscription, planType: "free" } };
    expect(accountPlanOptions(table([free, reader]))).toMatchObject([{ id: "free", count: 1 }]);
  });

  test("groups availability consistently with Pool without overriding order inside each group", () => {
    const accounts = [
      account("error", { operationalStatus: "unavailable" }),
      account("quota", { operationalStatus: "quotaWait" }),
      account("disabled", { operationalStatus: "disabled", enabled: false }),
      account("ready-z"),
      account("ready-a"),
    ];
    const order = new Map(accounts.map((item, index) => [`account:${item.id}`, index]));
    const rows = table(accounts);
    for (const group of [false, true]) {
      expect(filterAndSortAccountRows(rows, "", "all", "all", group, order).map(({ account }) => account.id)).toEqual(["ready-z", "ready-a", "quota", "error", "disabled"]);
    }
  });

  test("derives counts and plan options from the complete account list", () => {
    const accounts = [account("one", { oauthClientKind: "codex" }), account("two", { enabled: false, inPool: false, subscription: { planType: "business", activeUntilMs: null, status: "active", updatedAtMs: null } })];
    expect(accountCounts(accounts)).toEqual({ errorCount: 0, inPoolCount: 1, disabledCount: 1, authCounts: new Map([["codex", 1]]) });
    const rows = table(accounts);
    expect(accountPlanOptions(rows)).toMatchObject([{ id: "plus", count: 1 }, { id: "business", count: 1 }]);
    const visible = filterAndSortAccountRows(rows, "", "all", "included", true, new Map());
    expect([...accountPlanCounts(visible).values()]).toEqual([{ id: "plus", label: "Plus", count: 1 }]);
  });

  test("filters by query, plan, and participation while preserving runtime order", () => {
    const accounts = [account("first", { label: "Zed" }), account("second", { label: "Amy", inPool: false, subscription: { planType: "business", activeUntilMs: null, status: "active", updatedAtMs: null } })];
    const order = new Map([["account:second", 0], ["account:first", 1]]);
    const rows = table(accounts);
    expect(filterAndSortAccountRows(rows, "", "all", "all", false, order)).toEqual([rows[1], rows[0]]);
    expect(filterAndSortAccountRows(rows, "amy", "all", "excluded", false, order)).toEqual([rows[1]]);
    expect(filterAndSortAccountRows(rows, "", "plus", "all", false, order)).toEqual([rows[0]]);
  });

  test("a sign-in filter combines with search, plan, and pool filters", () => {
    const matching = account("matching", { label: "Test one", oauthClientKind: "siwc" });
    const accounts = [
      matching,
      account("codex", { label: "Test two", oauthClientKind: "codex" }),
      account("missing-method", { label: "Test three" }),
      account("excluded", { label: "Test four", oauthClientKind: "siwc", inPool: false }),
      account("other-plan", { label: "Test five", oauthClientKind: "siwc", subscription: { ...matching.subscription, planType: "business" } }),
      account("other-label", { label: "Other", oauthClientKind: "siwc" }),
    ];
    const rows = table(accounts);
    expect(filterAndSortAccountRows(rows, "test", "plus", "included", false, new Map(), "siwc")).toEqual([rows[0]]);
  });

  test("groups plan aliases without changing tied row order or raw plan search", () => {
    const plus = account("plus");
    const pro = account("pro", { identityHint: "same", subscription: { ...plus.subscription, planType: "pro" } });
    const proAlias = account("alias", { identityHint: "same", subscription: { ...plus.subscription, planType: "pro20x" } });
    const rows = table([proAlias, pro, plus]);
    expect(filterAndSortAccountRows(rows, "", "all", "all", true, new Map())).toEqual([rows[2], rows[0], rows[1]]);
    expect(filterAndSortAccountRows(rows, "pro20x", "pro-200", "all", true, new Map())).toEqual([rows[0]]);
    expect(accountPlanCounts(rows).get("pro-200")).toEqual({ id: "pro-200", label: "Pro 200", count: 2 });
  });

  test("filtering, grouping and counting reuse plan keys from the inventory", () => {
    let planReads = 0;
    const accounts = Array.from({ length: 1_000 }, (_, index) => {
      const item = account(`synthetic-${(index * 347) % 1_000}`);
      return { ...item, subscription: { ...item.subscription, get planType() {
        planReads += 1;
        return index % 2 ? "plus" : "business";
      } } };
    });
    const rows = table(accounts);
    const visible = filterAndSortAccountRows(rows, "", "plus", "all", true, new Map());
    expect(accountPlanOptions(rows).map(({ count }) => count)).toEqual([500, 500]);
    expect(accountPlanCounts(visible).get("plus")?.count).toBe(500);
    expect(visible.every(({ plan }) => plan.id === "plus")).toBe(true);
    expect(planReads).toBe(accounts.length);
  });

  test("keeps selection actions scoped to visible rows", () => {
    const all = [account("one"), account("two", { recoveryRequired: true })];
    const visible = [all[0]!];
    const state = accountSelectionState(visible, new Set(["one", "two"]));
    expect(state).toMatchObject({ selectedIds: ["one"], selectedCount: 1, allSelected: true, canIncludeSelected: false, canExcludeSelected: true });
    expect(accountSelectionState(visible, new Set())).toMatchObject({ selectedCount: 0, selectedIds: [], allSelected: false });
    expect(activeAccountPlan("removed", [])).toBe("all");
  });
});
