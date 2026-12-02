import type { AccountSummary, OAuthClientKind } from "./api/types";
import type { TFunction } from "i18next";
import { accountQuotaRefreshState } from "./accountStatus";
import { formatShortDateTime } from "./dateFormatting";
import { accountPlanOption, knownAccountPlanType } from "../../../../../shared/frontend/accountPlans";
import { hasBaseQuotaCounters, isFastSupplementalQuota } from "../../../../../shared/frontend/quotaFormatting";

export const accountRouteNames: Record<OAuthClientKind, string> = { codex: "Codex", siwc: "SIWC", excel_bps: "Excel / BPS" };

type AccountRouteIndex = {
  byId: ReadonlyMap<string, AccountSummary>;
  byGroup: ReadonlyMap<string, readonly AccountSummary[]>;
};

const routeIndexes = new WeakMap<readonly AccountSummary[], AccountRouteIndex>();

// Runtime inventories are immutable snapshots. Release the index with its
// snapshot; cache grouping only, never derived quota/auth decisions.
function accountRouteIndex(accounts: readonly AccountSummary[]): AccountRouteIndex {
  const cached = routeIndexes.get(accounts);
  if (cached) return cached;
  const byId = new Map<string, AccountSummary>();
  const byGroup = new Map<string, AccountSummary[]>();
  for (const account of accounts) {
    if (!byId.has(account.id)) byId.set(account.id, account);
    const groupId = account.routeGroupId;
    if (!groupId) continue;
    const group = byGroup.get(groupId);
    if (group) group.push(account);
    else byGroup.set(groupId, [account]);
  }
  const index = { byId, byGroup };
  routeIndexes.set(accounts, index);
  return index;
}

export function visibleAccounts(accounts: AccountSummary[]): AccountSummary[] {
  return accounts.filter((account) => !account.routeInactive);
}

export function accountRouteConnections(account: AccountSummary, accounts: readonly AccountSummary[]): AccountSummary[] {
  const index = accountRouteIndex(accounts);
  const current = index.byId.get(account.id) ?? account;
  const groupId = current.routeGroupId;
  // Preserve the caller-owned result array; sorting/removing a result cannot
  // mutate the index used by the other cards.
  return groupId ? index.byGroup.get(groupId)?.slice() ?? [] : [current];
}

export function preferredAccountRouteConnection(connections: readonly AccountSummary[], kind: OAuthClientKind) {
  let fallback: AccountSummary | undefined;
  for (const connection of connections) {
    if (connection.oauthClientKind !== kind) continue;
    if (!connection.recoveryRequired && connection.secretAvailable !== false && connection.authState.state === "active") return connection;
    fallback ??= connection;
  }
  return fallback;
}

// Display freshness only; mirrors the core's default QUOTA_STALE_AFTER_MS, not admission.
const ROUTE_METADATA_MAX_AGE_MS = 20 * 60_000;

export function accountMetadataObservation(account: AccountSummary, resource: "plan" | "quota") {
  const windows = resource === "quota"
    ? [account.quota.primary, account.quota.secondary,
      ...(account.quota.supplemental ?? []).filter((item) => !isFastSupplementalQuota(item)).map((item) => item.window),
    ].filter((window) => window != null)
    : [];
  const timestamps = resource === "plan" ? [account.subscription.updatedAtMs] : windows.map((window) => window.observedAtMs);
  const observedAtMs = timestamps.length && timestamps.every((time) => time != null && Number.isFinite(time) && time > 0 && time <= 8.64e15)
    ? Math.min(...timestamps as number[]) : null;
  const latestObservedAtMs = observedAtMs == null ? null : Math.max(...timestamps as number[]);
  const deadlines = resource === "plan" ? [account.subscription.activeUntilMs] : [account.subscription.activeUntilMs, ...windows.map((window) => window.resetAtMs)];
  const staleAtMs = observedAtMs == null ? null : Math.min(observedAtMs + ROUTE_METADATA_MAX_AGE_MS,
    ...deadlines.filter((time): time is number => time != null && Number.isFinite(time)));
  return { observedAtMs, latestObservedAtMs, staleAtMs };
}

export function accountMetadataDeadlines(accounts: readonly AccountSummary[] = []) {
  return accounts.flatMap((account) => [
    accountMetadataObservation(account, "plan").staleAtMs,
    accountMetadataObservation(account, "quota").staleAtMs,
    account.subscription.activeUntilMs,
    account.quota.primary?.resetAtMs,
    account.quota.secondary?.resetAtMs,
    ...(account.quotaLimitControls ?? []).map((control) => control.confirmedUntilMs),
    ...(account.quota.supplemental ?? []).map((item) => item.window.resetAtMs),
  ]);
}

function metadataObservationIsStale(
  account: AccountSummary,
  { latestObservedAtMs, staleAtMs }: ReturnType<typeof accountMetadataObservation>,
  nowMs: number,
) {
  return latestObservedAtMs == null || latestObservedAtMs > nowMs || staleAtMs == null || nowMs >= staleAtMs
    || account.quotaRefreshStatus === "failed" || Boolean(account.quota.error)
    || (account.refreshState != null && account.refreshState.quota !== "fresh");
}

export function accountMetadataIsStale(account: AccountSummary, resource: "plan" | "quota", nowMs: number) {
  return metadataObservationIsStale(account, accountMetadataObservation(account, resource), nowMs);
}

/** Format the linked reader's quota, not the selected route's admission state. */
export function linkedAccountQuotaState(source: AccountSummary, nowMs: number): "available" | "exhausted" | "weekly_exhausted" | "stale" {
  return accountMetadataIsStale(source, "quota", nowMs) ? "stale" : observedQuotaState(source);
}

function observedQuotaState(source: AccountSummary) {
  const windows = [source.quota.primary, source.quota.secondary];
  if (windows.some((window) => window?.availableBasisPoints === 0 && window.windowMinutes === 10_080)) {
    return "weekly_exhausted";
  }
  return source.quota.limitReached || windows.some((window) => window?.availableBasisPoints === 0)
    ? "exhausted" : "available";
}

export function accountMetadataPresentation(source: AccountSummary, resource: "plan" | "quota", nowMs: number, t: TFunction, locale: string) {
  const observation = accountMetadataObservation(source, resource);
  const { observedAtMs } = observation;
  const stale = metadataObservationIsStale(source, observation, nowMs);
  const time = observedAtMs != null && observedAtMs <= nowMs
    ? formatShortDateTime(observedAtMs, locale)
    : t("accounts.routeMetadataTimeUnknown");
  const quotaState = resource === "quota" && !stale ? observedQuotaState(source) : null;
  const client = source.oauthClientKind ? accountRouteNames[source.oauthClientKind] : t("common.unknown");
  const hint = [
    t("accounts.routeMetadataSource", { client, time }),
    stale ? t("accounts.routeMetadataStale") : null,
    quotaState === "exhausted" || quotaState === "weekly_exhausted"
      ? t(`accounts.linkedQuotaStatus.${quotaState}`, { client }) : null,
  ].filter(Boolean).join(" · ");
  return { hint, stale };
}

export type AccountDisplayPlan = { source: AccountSummary; planType: string | null };

/** A display reference, not entitlement or quota for the selected connection. */
export function accountDisplayPlan(account: AccountSummary, accounts: readonly AccountSummary[]): AccountDisplayPlan {
  return selectDisplayPlan(account, () => accountReferenceConnections(account, accounts));
}

function linkedPlanType(account: AccountSummary) {
  return account.subscription.status === "forbidden" || account.credentialDiagnostics?.recovery === "sign_in"
    ? null : knownAccountPlanType(account.subscription.planType);
}

function selectDisplayPlan(account: AccountSummary, connections: () => readonly AccountSummary[]): AccountDisplayPlan {
  const planType = knownAccountPlanType(account.subscription.planType);
  if (planType != null) return { source: account, planType };
  let latest = -1;
  let reference: AccountDisplayPlan | undefined;
  for (const connection of connections()) {
    const linkedPlan = linkedPlanType(connection);
    if (linkedPlan == null) continue;
    const observed = accountMetadataObservation(connection, "plan").observedAtMs ?? 0;
    if (observed > latest) {
      latest = observed;
      reference = { source: connection, planType: linkedPlan };
    }
  }
  return reference ?? { source: account, planType: null };
}

export function accountQuotaSource(account: AccountSummary, accounts: readonly AccountSummary[], nowMs = Date.now()) {
  return needsLinkedQuota(account)
    ? selectLinkedQuotaSource(account, accountReferenceConnections(account, accounts), nowMs)
    : account;
}

function needsLinkedQuota(account: AccountSummary) {
  return account.oauthClientKind === "siwc" && !account.quota.limitReached && !hasBaseQuotaCounters(account.quota);
}

function selectLinkedQuotaSource(account: AccountSummary, connections: readonly AccountSummary[], nowMs: number) {
  const limitSourceId = account.quotaLimitSourceAccountId;
  if (limitSourceId && account.quotaLimitControls?.some(control => (control.confirmedUntilMs ?? 0) > nowMs)) {
    const source = connections.find(connection => connection.id === limitSourceId);
    if (source) return source;
  }

  let quota = account;
  for (const connection of connections) {
    if (!hasBaseQuotaCounters(connection.quota) || connection.subscription.status === "forbidden") continue;
    const credentials = connection.credentialDiagnostics;
    if (credentials != null && !credentials.hasRefreshToken
      && credentials.expiresAtMs != null && nowMs >= credentials.expiresAtMs) continue;
    if (quota === account || prefersQuotaSource(connection, quota, nowMs)) quota = connection;
  }
  return quota;
}

function prefersQuotaSource(next: AccountSummary, current: AccountSummary, nowMs: number) {
  const hasFreshBpsZero = (account: AccountSummary) =>
    account.oauthClientKind === "excel_bps" && account.quotaRefreshStatus !== "failed" && !account.quota.error
    && (account.subscription.activeUntilMs == null || nowMs < account.subscription.activeUntilMs)
    && [account.quota.primary, account.quota.secondary].some((window) =>
      window?.availableBasisPoints === 0 && window.observedAtMs > 0 && window.observedAtMs <= nowMs
      && nowMs < window.observedAtMs + ROUTE_METADATA_MAX_AGE_MS && (window.resetAtMs == null || nowMs < window.resetAtMs));
  const nextZero = hasFreshBpsZero(next);
  const currentZero = hasFreshBpsZero(current);
  if (nextZero !== currentZero) return nextZero;
  const nextObservation = accountMetadataObservation(next, "quota");
  const currentObservation = accountMetadataObservation(current, "quota");
  const nextStale = metadataObservationIsStale(next, nextObservation, nowMs);
  const currentStale = metadataObservationIsStale(current, currentObservation, nowMs);
  if (nextStale !== currentStale) return !nextStale;
  const nextIsBps = next.oauthClientKind === "excel_bps";
  const currentIsBps = current.oauthClientKind === "excel_bps";
  if (!nextStale && nextIsBps !== currentIsBps) return nextIsBps;
  return (nextObservation.observedAtMs ?? 0) > (currentObservation.observedAtMs ?? 0);
}

function accountMetadataConnections(account: AccountSummary, accounts: readonly AccountSummary[]) {
  return accountRouteConnections(account, accounts).filter((connection) =>
    connection.id !== account.id && connection.oauthClientKind !== "siwc" && !connection.recoveryRequired
    && connection.secretAvailable !== false && connection.enabled !== false && !connection.draining
    && connection.health !== "blocked" && connection.health !== "unhealthy"
    && accountQuotaRefreshState(connection) !== "requires_reauth" && connection.authState.state !== "error");
}

function accountReferenceConnections(account: AccountSummary, accounts: readonly AccountSummary[]) {
  return account.recoveryRequired || accountQuotaRefreshState(account) === "requires_reauth"
    ? [] : accountMetadataConnections(account, accounts);
}

/** Reset credits stay with the native connection that can verify and redeem them. */
export function accountResetCreditsSource(account: AccountSummary, accounts: readonly AccountSummary[]): AccountSummary | null {
  if (account.oauthClientKind !== "siwc") return account;
  return accountMetadataConnections(account, accounts)
    .filter((connection) => connection.authState.state === "active" && connection.quota.resetCreditsAvailable != null)
    .reduce<AccountSummary | null>((source, connection) => source == null
      || (connection.quota.updatedAtMs ?? 0) > (source.quota.updatedAtMs ?? 0) ? connection : source, null);
}

/** Resolve a card's references from one set of usable connections. */
export function accountCardMetadata(account: AccountSummary, accounts: readonly AccountSummary[], nowMs: number) {
  let references: readonly AccountSummary[] | undefined;
  const connections = () => references ??= accountReferenceConnections(account, accounts);
  const plan = selectDisplayPlan(account, connections);
  return {
    plan,
    quota: needsLinkedQuota(account) ? selectLinkedQuotaSource(account, connections(), nowMs) : account,
    subscription: account.subscription.activeUntilMs == null && plan.planType != null
      ? selectSubscriptionSource(account, plan.planType, connections()) : account,
  };
}

/** A linked date describes the displayed plan, not the selected token. */
function selectSubscriptionSource(account: AccountSummary, planType: string, connections: readonly AccountSummary[]) {
  const planId = accountPlanOption(planType, "unknown").id;
  let source = account;
  for (const connection of connections) {
    if (connection.subscription.activeUntilMs == null) continue;
    const linkedPlan = linkedPlanType(connection);
    if (linkedPlan == null || accountPlanOption(linkedPlan, "unknown").id !== planId) continue;
    if (source === account || (connection.subscription.updatedAtMs ?? 0) > (source.subscription.updatedAtMs ?? 0)) source = connection;
  }
  return source;
}

export function expandAccountRouteIds(ids: string[], accounts: AccountSummary[]): string[] {
  if (!ids.length) return [];
  const index = accountRouteIndex(accounts);
  const expanded = new Set<string>();
  for (const id of ids) {
    const account = index.byId.get(id);
    const connections = account?.routeGroupId ? index.byGroup.get(account.routeGroupId) : undefined;
    if (connections) {
      for (const connection of connections) expanded.add(connection.id);
    } else expanded.add(id);
  }
  return [...expanded];
}
