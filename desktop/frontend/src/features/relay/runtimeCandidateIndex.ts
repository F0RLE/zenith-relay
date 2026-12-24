import type { CandidateRuntimeSnapshot } from "./api/types";
import { activeModelCounts, activeRequestCount } from "./routingOrder";
import { modelIdKey } from "@shared/models/modelCatalog";

type MemberRuntime = {
  candidates: CandidateRuntimeSnapshot | [CandidateRuntimeSnapshot, ...CandidateRuntimeSnapshot[]];
  active: boolean;
  busy: boolean;
};

type RuntimeCandidateIndex = {
  positions: ReadonlyMap<string, number>;
  get(key: string): CandidateRuntimeSnapshot | undefined;
  isBusy(key: string): boolean;
};

const EMPTY_ORDER: readonly CandidateRuntimeSnapshot[] = [];
const indexByOrder = new WeakMap<readonly CandidateRuntimeSnapshot[], RuntimeCandidateIndex>();

/** Share one member index across readers of an immutable routing order. */
export function indexRuntimeCandidates(order = EMPTY_ORDER): RuntimeCandidateIndex {
  const cached = indexByOrder.get(order);
  if (cached) return cached;

  const members = new Map<string, MemberRuntime>();
  const positions = new Map<string, number>();
  for (const [position, candidate] of order.entries()) {
    const { memberKey } = candidate;
    if (!memberKey) continue;
    const active = activeRequestCount(candidate) > 0;
    // Reservations block route changes even without a displayed request.
    const busy = active || candidate.inFlight > 0;
    const member = members.get(memberKey);
    if (!member) {
      members.set(memberKey, { candidates: candidate, active, busy });
      positions.set(memberKey, position);
      continue;
    }
    if (active && !member.active) positions.set(memberKey, position);
    member.active ||= active;
    member.busy ||= busy;
    if (Array.isArray(member.candidates)) member.candidates.push(candidate);
    else member.candidates = [member.candidates, candidate];
  }
  const index: RuntimeCandidateIndex = {
    positions,
    get(key) {
      const member = members.get(key);
      if (!member) return undefined;
      if (Array.isArray(member.candidates)) member.candidates = combineMemberCandidates(member.candidates);
      return member.candidates;
    },
    isBusy: (key) => members.get(key)?.busy ?? false,
  };
  indexByOrder.set(order, index);
  return index;
}

function combineMemberCandidates(memberCandidates: [CandidateRuntimeSnapshot, ...CandidateRuntimeSnapshot[]]): CandidateRuntimeSnapshot {
  const firstCandidate = memberCandidates[0];
  const available = memberCandidates.some((candidate) => candidate.available);
  const selectionRanks = memberCandidates.flatMap((candidate) => candidate.selectionRank == null ? [] : [candidate.selectionRank]);
  return {
    candidateId: firstCandidate.candidateId,
    memberKey: firstCandidate.memberKey,
    kind: firstCandidate.kind,
    available,
    quotaWait: !available && memberCandidates.some((candidate) => candidate.quotaWait),
    balanceWait: !available && memberCandidates.every((candidate) => candidate.balanceWait === true),
    linkedQuotaWait: !available && memberCandidates.some((candidate) => candidate.linkedQuotaWait),
    capacityWait: !available && memberCandidates.some((candidate) => candidate.capacityWait),
    ...(firstCandidate.dispatchSlots == null ? {} : { dispatchSlots: firstCandidate.dispatchSlots }),
    minuteWait: !available && memberCandidates.some((candidate) => candidate.minuteWait),
    runtimeWait: !available && memberCandidates.some((candidate) => candidate.runtimeWait),
    nextForNewRequest: memberCandidates.some((candidate) => candidate.nextForNewRequest),
    selectionRank: selectionRanks.length ? Math.min(...selectionRanks) : null,
    ...(firstCandidate.activityRevision == null ? {} : { activityRevision: firstCandidate.activityRevision }),
    ...(firstCandidate.runtimeId == null ? {} : { runtimeId: firstCandidate.runtimeId }),
    inFlight: memberCandidates.reduce((total, candidate) => total + candidate.inFlight, 0),
    activeRequestCount: memberCandidates.reduce((total, candidate) => total + activeRequestCount(candidate), 0),
    activeModels: activeModelCounts(memberCandidates),
    modelRetries: aggregateModelRetries(memberCandidates),
    allModelsHaveRetry: !available && memberCandidates.every((candidate) => candidate.allModelsHaveRetry === true),
    lastUsedAtMs: memberCandidates.reduce<number | null>((latestUsageAtMs, candidate) =>
      candidate.lastUsedAtMs != null && (latestUsageAtMs == null || candidate.lastUsedAtMs > latestUsageAtMs) ? candidate.lastUsedAtMs : latestUsageAtMs, null),
    nextRetryAtMs: memberCandidates.reduce<number | null>((earliestRetryAtMs, candidate) =>
      candidate.nextRetryAtMs != null && (earliestRetryAtMs == null || candidate.nextRetryAtMs < earliestRetryAtMs) ? candidate.nextRetryAtMs : earliestRetryAtMs, null),
    halfOpen: memberCandidates.some((candidate) => candidate.halfOpen),
    dispatches: memberCandidates.reduce((total, candidate) => total + candidate.dispatches, 0),
  };
}

function aggregateModelRetries(candidates: CandidateRuntimeSnapshot[]) {
  const earliestRetryByModel = new Map<string, { model: string; retryAtMs: number }>();
  for (const candidate of candidates) {
    for (const retry of candidate.modelRetries ?? []) {
      if (!retry.model || !Number.isFinite(retry.retryAtMs)) continue;
      const key = modelIdKey(retry.model);
      const earliestRetry = earliestRetryByModel.get(key);
      if (!earliestRetry || retry.retryAtMs < earliestRetry.retryAtMs) {
        earliestRetryByModel.set(key, { model: retry.model, retryAtMs: retry.retryAtMs });
      }
    }
  }
  return [...earliestRetryByModel.values()].sort((left, right) => left.retryAtMs - right.retryAtMs || left.model.localeCompare(right.model));
}
