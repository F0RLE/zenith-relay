import { accountPlanOption, compareAccountPlans } from "../accounts/accountPlans";
import { compareStableText, createQueryMatcher, selectionState } from "../collections/collectionHelpers";
import type { ConnectionStatusTone } from "../connections/connectionStatus";

export type PoolPickerView = "all" | "accounts" | "sources" | "selected";
export const memberHealthOrder = ["ready", "cooldown", "error", "disabled", "info"] as const;
export type MemberPickerHealth = typeof memberHealthOrder[number];
export type HealthFilter = "all" | MemberPickerHealth;

export function memberPickerHealth(tone: ConnectionStatusTone): MemberPickerHealth {
  return tone === "warning" ? "cooldown" : tone === "saved" ? "ready" : tone;
}

export function compareMemberPickerHealth(left: MemberPickerHealth, right: MemberPickerHealth) {
  return memberHealthOrder.indexOf(left) - memberHealthOrder.indexOf(right);
}

export type PoolPickerEntry = {
  /** Host-scoped key, including the revision when admission depends on it. */
  id: string;
  kind: "account" | "api";
  name: string;
  tone: ConnectionStatusTone;
  health?: MemberPickerHealth;
  plan?: string | null | undefined;
  unavailable?: string;
  search?: readonly (string | null | undefined)[];
};

type Filters = {
  query: string; view: PoolPickerView; plan: string; health: HealthFilter;
  unknownPlan: string; locale?: string; separateKinds?: boolean | undefined;
};

/** Search affects the visible scope, never the selection or its admission checks. */
export function poolPickerModel<T extends PoolPickerEntry>(
  entries: readonly T[], selection: ReadonlySet<string>, filters: Filters,
) {
  const current = new Map<string, T>();
  const plansByName = new Map<string | null, ReturnType<typeof accountPlanOption>>();
  const planFor = (item: T) => {
    const key = item.plan ?? null;
    let plan = plansByName.get(key);
    if (!plan) {
      plan = accountPlanOption(key, filters.unknownPlan);
      plansByName.set(key, plan);
    }
    return plan;
  };
  const plansById = new Map<string, ReturnType<typeof accountPlanOption>>();
  for (const item of entries) {
    if (!item.unavailable && selection.has(item.id)) current.set(item.id, item);
    if (item.kind !== "account") continue;
    const plan = planFor(item);
    plansById.set(plan.id, plan);
  }
  // Preserve the user's selection order, but use only current, eligible revisions.
  const selected: T[] = [];
  let selectedKind: T["kind"] | undefined;
  for (const id of selection) {
    const item = current.get(id);
    if (!item || selectedKind && item.kind !== selectedKind) continue;
    if (filters.separateKinds) selectedKind = item.kind;
    selected.push(item);
  }
  const selectable = (item: T) => !item.unavailable && (!selectedKind || item.kind === selectedKind);
  const checked = (item: T) => selectable(item) && selection.has(item.id);
  const plans = [...plansById.values()].sort(compareAccountPlans);
  const activePlan = filters.view === "accounts" && plansById.has(filters.plan) ? filters.plan : "all";
  const matches = createQueryMatcher(filters.query, filters.locale);
  const healthFor = (item: T) => item.health ?? memberPickerHealth(item.tone);
  const counts = new Map<MemberPickerHealth, number>();
  const listed = entries.filter(item => {
    if (filters.view === "selected" && !checked(item)) return false;
    if (filters.view === "accounts" && item.kind !== "account") return false;
    if (filters.view === "sources" && item.kind !== "api") return false;
    const plan = item.kind === "account" ? planFor(item) : undefined;
    if (activePlan !== "all" && plan?.id !== activePlan) return false;
    if (matches && !matches(item.name, item.plan, plan?.label) && !item.search?.some(value => matches(value))) return false;
    const health = healthFor(item);
    counts.set(health, (counts.get(health) ?? 0) + 1);
    return true;
  });
  const healthOptions = memberHealthOrder.filter(key => counts.has(key)).map(health => ({ health, count: counts.get(health)! }));
  const activeHealth: HealthFilter = filters.health !== "all" && counts.has(filters.health) ? filters.health : "all";
  const accounts: (T & { kind: "account" })[] = [];
  const sources: (T & { kind: "api" })[] = [];
  const shownIds: string[] = [];
  let shownChecked = 0;
  let shownKind: T["kind"] | undefined;
  let mixed = false;
  for (const item of listed) {
    if (activeHealth !== "all" && healthFor(item) !== activeHealth) continue;
    if (item.kind === "account") accounts.push(item as T & { kind: "account" });
    else sources.push(item as T & { kind: "api" });
    if (!selectable(item)) continue;
    shownKind ??= item.kind;
    if (filters.separateKinds && item.kind !== shownKind) mixed = true;
    shownIds.push(item.id);
    if (selection.has(item.id)) shownChecked++;
  }
  const byHealth = (a: T, b: T) => compareMemberPickerHealth(healthFor(a), healthFor(b));
  const byName = (a: T, b: T) => compareStableText(a.name, b.name);
  accounts.sort((a, b) => byHealth(a, b) || compareAccountPlans(planFor(a), planFor(b)) || byName(a, b));
  sources.sort((a, b) => byHealth(a, b) || byName(a, b));
  const shown = selectionState(shownIds.length, shownChecked);
  return {
    accounts, sources, selected, selectedKind, checked, selectable, shownIds, shown, canToggleShown: !!shownIds.length && !mixed,
    plans, planFor, activePlan, healthOptions, activeHealth, listedCount: listed.length, visibleCount: accounts.length + sources.length,
  };
}
