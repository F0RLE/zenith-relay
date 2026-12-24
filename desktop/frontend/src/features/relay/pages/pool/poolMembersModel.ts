import type { CandidateRuntimeSnapshot, RuntimeSnapshot } from "@/features/relay/api/types";
import { accountDisplayStatus, candidateWaitStatus, currentAccountErrorCode, type MemberDisplayStatus } from "@/features/relay/accountStatus";
import { providerCreditsSummary, type ProviderCreditsSummary } from "@/features/relay/providerCredits";
import { activeModelCounts, activeRequestCount } from "@/features/relay/routingOrder";
import { indexRuntimeCandidates } from "@/features/relay/runtimeCandidateIndex";
import type { PoolMember } from "@/features/relay/poolHelpers";
import { modelIdKey } from "@shared/models/modelCatalog";
import { poolMemberKey } from "@shared/pool/poolRotation";
import { poolStatusCounts } from "@shared/pool/poolStatus";
import { providerPayment } from "@shared/accounts/providerFailure";
import { sourceFailureCode } from "@shared/connections/connectionStatus";

export type PoolProviderCreditsSummary = ProviderCreditsSummary;

export type PoolActivityState = {
  activeMembers: PoolMember[];
  activeRequestTotal: number;
  activeModels: ReturnType<typeof activeModelCounts>;
  lastUsedMember: PoolMember | null;
  lastActivityMember: PoolMember | null;
};

export function poolMembersFromRuntime(runtime: RuntimeSnapshot | null): PoolMember[] {
  if (!runtime) return [];
  return [
    ...runtime.accounts
      .filter((account) => account.inPool && !account.routeInactive)
      .map((account) => ({ ...account, kind: "account" as const })),
    ...runtime.sources
      .filter((source) => source.inPool)
      .map((source) => ({ ...source, kind: "source" as const })),
  ];
}

export function poolMemberRuntimeStates(
  members: readonly PoolMember[],
  runtimeOrder: readonly CandidateRuntimeSnapshot[],
) {
  const { get: runtimeFor } = indexRuntimeCandidates(runtimeOrder);
  return new Map(members.map((member) => {
    const key = poolMemberKey(member);
    return [key, runtimeFor(key)] as const;
  }));
}

export function orderedPoolMembers<T extends { kind: "account" | "source"; id: string }>(
  members: readonly T[],
  memberOrder: readonly string[] = [],
): T[] {
  const remaining = new Map(members.map((member) => [poolMemberKey(member), member]));
  const ordered: T[] = [];
  for (const key of memberOrder) {
    const member = remaining.get(key);
    if (member) {
      ordered.push(member);
      remaining.delete(key);
    }
  }
  // Retain newly observed inventory while its backend projection catches up.
  return [...ordered, ...remaining.values()];
}

/** Explicit live waits narrow readiness; a bare unavailable preview can be stale. */
export function poolMemberDisplayStatus(member: PoolMember, candidate?: CandidateRuntimeSnapshot): MemberDisplayStatus {
  if (member.kind === "account") return accountDisplayStatus(member, candidate);
  if (!member.enabled) return "disabled";
  if (member.draining) return "draining";
  if (member.operationalStatus === "disabled") return "disabled";
  if (!member.secretAvailable) return "unavailable";
  if (providerPayment(sourceFailureCode(member))) return "paymentRequired";
  return candidateWaitStatus(candidate) ?? member.operationalStatus;
}

export function poolActivityState(
  members: readonly PoolMember[],
  runtimeByMember: ReadonlyMap<string, CandidateRuntimeSnapshot | undefined>,
  runtimeOrder: readonly CandidateRuntimeSnapshot[],
  lastActivityMemberKey?: string | null,
): PoolActivityState {
  const membersByKey = new Map<string, PoolMember>();
  const activeMembers: PoolMember[] = [];
  const activeRuntime: CandidateRuntimeSnapshot[] = [];
  let activeRequestTotal = 0;
  for (const member of members) {
    const key = poolMemberKey(member);
    membersByKey.set(key, member);
    const candidate = runtimeByMember.get(key);
    const count = activeRequestCount(candidate);
    if (candidate && count > 0) {
      activeMembers.push(member);
      activeRuntime.push(candidate);
      activeRequestTotal += count;
    }
  }
  const activeModels = activeModelCounts(activeRuntime);
  const lastUsedRuntime = runtimeOrder.reduce<CandidateRuntimeSnapshot | null>((latest, candidate) => (
    candidate.lastUsedAtMs != null
      && (latest?.lastUsedAtMs == null || candidate.lastUsedAtMs > latest.lastUsedAtMs)
      ? candidate
      : latest
  ), null);
  const lastUsedMember = lastUsedRuntime
    ? membersByKey.get(lastUsedRuntime.memberKey) ?? null
    : null;
  const lastActivityMember = lastActivityMemberKey ? membersByKey.get(lastActivityMemberKey) ?? null : null;
  return {
    activeMembers,
    activeRequestTotal,
    activeModels,
    lastUsedMember,
    lastActivityMember,
  };
}

function memberIsRouteReady(member: PoolMember) {
  if (!member.inPool || !member.enabled || member.draining || member.operationalStatus !== "rotation") return false;
  if (member.kind === "source" && !member.secretAvailable) return false;
  if (member.kind === "account" && (!member.secretAvailable || !member.proxyAvailable)) return false;
  return true;
}

/** Missing route telemetry preserves configured-member availability. */
export function poolRoutingAvailability(
  members: readonly PoolMember[],
  visibleModelIds: readonly string[],
  activeRequestTotal: number,
): "active" | "ready" | "noModels" | "unavailable" {
  if (activeRequestTotal > 0) return "active";
  let visible: Set<string> | undefined;
  for (const member of members) {
    if (!memberIsRouteReady(member)) continue;
    const modelKeys = visible ??= new Set(visibleModelIds.map((model) => modelIdKey(model)));
    if (member.models.some((model) => modelKeys.has(modelIdKey(model)))) return "ready";
  }
  return visible ? "noModels" : "unavailable";
}

export function poolMemberStatusCounts(
  members: readonly PoolMember[],
  runtimeByMember?: ReadonlyMap<string, CandidateRuntimeSnapshot | undefined>,
) {
  return poolStatusCounts(members, member => ({
    status: poolMemberDisplayStatus(member, runtimeByMember?.get(poolMemberKey(member))),
    hasError: !!(member.kind === "account" ? currentAccountErrorCode(member) : sourceFailureCode(member)),
  }));
}

/**
 * Sums only provider-reported credits from accounts currently in the pool.
 * Reset credits, API-equivalent estimates, and source balances are separate
 * ledgers and must not appear in this total.
 */
export function poolProviderCreditsSummary(
  members: readonly PoolMember[],
): PoolProviderCreditsSummary | null {
  return providerCreditsSummary(
    members
      .filter((member): member is Extract<PoolMember, { kind: "account" }> => member.kind === "account" && member.inPool),
  );
}
