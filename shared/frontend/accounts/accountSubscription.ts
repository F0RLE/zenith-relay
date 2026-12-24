import { accountPlanOption, knownAccountPlanType } from "./accountPlans";

export type SubscriptionDisplay = {
  planType: string | null;
  activeUntilMs: number | null;
  updatedAtMs: number | null;
};

export function selectSubscriptionPlan<T>(
  account: T, connections: () => readonly T[], read: (source: T) => SubscriptionDisplay,
) {
  const ownPlan = knownAccountPlanType(read(account).planType);
  if (ownPlan != null) return { source: account, planType: ownPlan };
  let latest = -1;
  let result: { source: T; planType: string } | undefined;
  for (const source of connections()) {
    const { planType, updatedAtMs } = read(source);
    const plan = knownAccountPlanType(planType);
    const observed = validAccountTimestamp(updatedAtMs) ? updatedAtMs : 0;
    if (plan != null && observed > latest) {
      result = { source, planType: plan };
      latest = observed;
    }
  }
  return result ?? { source: account, planType: null };
}

/** A linked date describes the displayed plan, not the selected token. */
export function selectSubscriptionSource<T>(
  account: T, planType: string | null, connections: () => readonly T[], read: (source: T) => SubscriptionDisplay,
) {
  if (validAccountTimestamp(read(account).activeUntilMs) || planType == null) return account;
  const planId = accountPlanOption(planType, "").id;
  if (planId === "unknown") return account;
  let source = account;
  let latest = -1;
  for (const connection of connections()) {
    const { planType, activeUntilMs, updatedAtMs } = read(connection);
    if (!validAccountTimestamp(activeUntilMs) || accountPlanOption(planType, "").id !== planId) continue;
    const observed = validAccountTimestamp(updatedAtMs) ? updatedAtMs : 0;
    if (observed > latest) {
      source = connection;
      latest = observed;
    }
  }
  return source;
}

export function validAccountTimestamp(value: number | null | undefined): value is number {
  return value != null && Number.isFinite(value) && value > 0 && value <= 8.64e15;
}

let timestampFormatter: { locale: string; value: Intl.DateTimeFormat } | undefined;

export function accountTimestampFormatter(locale: string) {
  if (timestampFormatter?.locale !== locale) {
    timestampFormatter = { locale, value: new Intl.DateTimeFormat(locale, {
      day: "2-digit", month: "2-digit", year: "numeric", hour: "2-digit", minute: "2-digit",
    }) };
  }
  return timestampFormatter.value;
}
