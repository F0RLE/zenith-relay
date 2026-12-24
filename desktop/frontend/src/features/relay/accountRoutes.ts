import type { AccountSummary, OAuthClientKind } from "./api/types";
import type { TFunction } from "i18next";
import { accountQuotaRefreshState } from "./accountStatus";
import { formatShortDateTime } from "./dateFormatting";
import { exhaustedQuotaWindows, metadataIsStale, metadataObservation, needsLinkedQuota,
  quotaBoundaries, quotaReferenceObservation, selectQuotaReference } from "@shared/quota/accountQuotaReference";
import { selectSubscriptionPlan, selectSubscriptionSource } from "@shared/accounts/accountSubscription";
import { accountSignInMethods as accountRouteNames, quotaSignInOrder } from "@shared/accounts/sign-in/accountSignInMethods";

export { accountRouteNames };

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

export function accountRouteGroup(account: AccountSummary, accounts: readonly AccountSummary[]): readonly AccountSummary[] {
  const index = accountRouteIndex(accounts);
  const current = index.byId.get(account.id) ?? account;
  const groupId = current.routeGroupId;
  return groupId ? index.byGroup.get(groupId) ?? [] : [current];
}

export function accountRouteConnections(account: AccountSummary, accounts: readonly AccountSummary[]): AccountSummary[] {
  // Preserve the caller-owned result array; sorting/removing a result cannot
  // mutate the index used by the other cards.
  return accountRouteGroup(account, accounts).slice();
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

function quotaReference(account: AccountSummary) {
  return {
    method: account.oauthClientKind ?? null,
    quota: account.quota,
    subscriptionUntilMs: account.subscription.activeUntilMs,
    failed: account.quotaRefreshStatus === "failed",
    pending: account.refreshState != null && account.refreshState.quota !== "fresh",
  };
}

export function accountMetadataObservation(account: AccountSummary, resource: "plan" | "quota") {
  return resource === "quota" ? quotaReferenceObservation(quotaReference(account))
    : metadataObservation([account.subscription.updatedAtMs], [account.subscription.activeUntilMs]);
}

export function accountMetadataDeadlines(accounts: readonly AccountSummary[] = []) {
  return accounts.flatMap(account => {
    const plan = accountMetadataObservation(account, "plan");
    return [plan.latestObservedAtMs, plan.staleAtMs, ...quotaBoundaries(account.quota, account.subscription.activeUntilMs),
      account.linkedMetadataEligible ? linkedQuotaAuthDeadline(account) : null,
      ...(account.quotaLimitControls ?? []).map(control => control.confirmedUntilMs)];
  });
}

function metadataObservationIsStale(
  account: AccountSummary,
  observation: ReturnType<typeof accountMetadataObservation>,
  nowMs: number,
) {
  return metadataIsStale(observation, nowMs)
    || account.quotaRefreshStatus === "failed" || Boolean(account.quota.error)
    || (account.refreshState != null && account.refreshState.quota !== "fresh");
}

function observedExhaustion(quota: AccountSummary["quota"]) {
  const windows = exhaustedQuotaWindows(quota);
  if (windows.some(window => window.windowMinutes === 10_080)) return "weekly_exhausted";
  return quota.limitReached || windows.length ? "exhausted" : null;
}

export function accountMetadataPresentation(source: AccountSummary, resource: "plan" | "quota", nowMs: number, t: TFunction, locale: string) {
  const observation = accountMetadataObservation(source, resource);
  const { observedAtMs } = observation;
  const stale = metadataObservationIsStale(source, observation, nowMs);
  const time = observedAtMs != null && observedAtMs <= nowMs
    ? formatShortDateTime(observedAtMs, locale)
    : t("accounts.routeMetadataTimeUnknown");
  const exhaustion = resource === "quota" && !stale ? observedExhaustion(source.quota) : null;
  const client = source.oauthClientKind ? accountRouteNames[source.oauthClientKind] : t("common.unknown");
  const hint = [
    t("accounts.routeMetadataSource", { client, time }),
    stale ? t("accounts.routeMetadataStale") : null,
    exhaustion ? t(`accounts.linkedQuotaStatus.${exhaustion}`, { client }) : null,
  ].filter(Boolean).join(" · ");
  return { hint, stale };
}

export type AccountDisplayPlan = { source: AccountSummary; planType: string | null };
const readSubscription = (account: AccountSummary) => account.subscription;

/** A display reference, not entitlement or quota for the selected connection. */
export function accountDisplayPlan(account: AccountSummary, accounts: readonly AccountSummary[]): AccountDisplayPlan {
  return selectSubscriptionPlan(account, () => accountReferenceConnections(account, accounts, Date.now()), readSubscription);
}

function linkedQuotaAuthDeadline(account: AccountSummary) {
  const credentials = account.credentialDiagnostics;
  return credentials?.hasRefreshToken === false ? credentials.expiresAtMs : null;
}

function quotaReaderNeedsSignIn(account: AccountSummary, nowMs: number) {
  const status = accountQuotaRefreshState(account);
  return account.secretAvailable === false || status === "requires_reauth"
    || account.credentialDiagnostics?.recovery === "sign_in"
    || nowMs >= (linkedQuotaAuthDeadline(account) ?? Infinity)
    || (status === "failed" && account.quota.error?.code === "quota_unauthorized");
}

/** A missing reading on a usable connection is not a request for another grant. */
export function linkedQuotaIssue(account: AccountSummary, accounts: readonly AccountSummary[], nowMs: number) {
  const readers = accountReferenceConnections(account, accounts, nowMs);
  if (readers.some(reader => reader.quotaRefreshStatus === "refreshing")) return "refreshing";
  if (readers.some(reader => reader.quotaRefreshStatus === "failed" || reader.quota.error)) return "failed";
  if (readers.some(reader => reader.quotaRefreshStatus === "pending")) return "pending";
  return readers.length ? "not_available" : null;
}

/** A missing reader can be connected; an unauthorized reader must renew its own grant. */
export function accountQuotaSignInOptions(account: AccountSummary, accounts: readonly AccountSummary[], nowMs: number) {
  const connections = accountRouteConnections(account, accounts);
  return quotaSignInOrder
    .map((kind) => ({ kind, saved: preferredAccountRouteConnection(connections, kind) }))
    .filter(({ saved }) => !saved || (!saved.recoveryRequired && quotaReaderNeedsSignIn(saved, nowMs)));
}

function selectLinkedQuotaSource(account: AccountSummary, connections: readonly AccountSummary[], nowMs: number) {
  return selectQuotaReference(connections, account.quotaLimitControls, nowMs, connection =>
    ({ ...quotaReference(connection), pinned: connection.id === account.quotaLimitSourceAccountId }))?.source ?? account;
}

function accountReferenceConnections(account: AccountSummary, accounts: readonly AccountSummary[], nowMs: number) {
  return account.recoveryRequired || accountQuotaRefreshState(account) === "requires_reauth"
    ? [] : accountRouteGroup(account, accounts).filter(connection =>
      connection.id !== account.id && connection.linkedMetadataEligible && !connection.recoveryRequired
      && !quotaReaderNeedsSignIn(connection, nowMs));
}

/** Reset credits stay with the native connection that can verify and redeem them. */
export function accountResetCreditsSource(account: AccountSummary, accounts: readonly AccountSummary[], nowMs = Date.now()): AccountSummary | null {
  if (quotaReaderNeedsSignIn(account, nowMs)) return null;
  if (account.oauthClientKind !== "siwc") return account;
  return accountReferenceConnections(account, accounts, nowMs)
    .filter((connection) => connection.authState.state === "active" && connection.quota.resetCreditsAvailable != null)
    .reduce<AccountSummary | null>((source, connection) => source == null
      || (connection.quota.updatedAtMs ?? 0) > (source.quota.updatedAtMs ?? 0) ? connection : source, null);
}

/** Resolve a card's references from one set of usable connections. */
export function accountCardMetadata(account: AccountSummary, accounts: readonly AccountSummary[], nowMs: number) {
  let references: readonly AccountSummary[] | undefined;
  const connections = () => references ??= accountReferenceConnections(account, accounts, nowMs);
  const plan = selectSubscriptionPlan(account, connections, readSubscription);
  return {
    plan,
    quota: needsLinkedQuota(account.oauthClientKind, account.quota)
      ? selectLinkedQuotaSource(account, connections(), nowMs) : account,
    subscription: selectSubscriptionSource(account, plan.planType, connections, readSubscription),
  };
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
