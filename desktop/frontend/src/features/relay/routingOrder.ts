import type { CandidateRuntimeSnapshot, PoolRotationView, RuntimeActivitySnapshot, RuntimeSnapshot } from "./api/types";
import { modelIdKey } from "@shared/models/modelCatalog";
import { poolMemberKey } from "@shared/pool/poolRotation";

export function preferNewerPoolRotation(
  current: PoolRotationView | undefined,
  incoming: PoolRotationView | null | undefined,
  runtimeAccepted: boolean,
) {
  if (!incoming) return current;
  if (!current) return incoming;
  const revision = (incoming.inventoryRevision ?? 0) - (current.inventoryRevision ?? 0);
  return revision > 0 || (revision === 0 && runtimeAccepted) ? incoming : current;
}

/** Render the backend's member projection; activity alone never grants readiness. */
export function applyPoolRotation(
  snapshot: RuntimeSnapshot,
  rotation: PoolRotationView | undefined,
  order = snapshot.gateway.routingOrder ?? [],
): RuntimeSnapshot {
  const statuses = rotation?.memberStatuses;
  const project = <T extends { id: string; operationalStatus: string }>(members: T[], kind: "account" | "source") => {
    let changed = false;
    const projected = members.map((member) => {
      const status = statuses?.[poolMemberKey({ kind, id: member.id })];
      if (status == null || status === member.operationalStatus) return member;
      changed = true;
      return { ...member, operationalStatus: status };
    });
    return changed ? projected : members;
  };
  return {
    ...snapshot,
    accounts: project(snapshot.accounts, "account"),
    sources: project(snapshot.sources, "source"),
    gateway: { ...snapshot.gateway, routingOrder: order, ...(rotation ? { poolRotation: rotation } : {}) },
  };
}

export function sameRuntimeOrder(
  left: readonly CandidateRuntimeSnapshot[],
  right: readonly CandidateRuntimeSnapshot[],
) {
  return left === right || (left.length === right.length
    && left.every((candidate, index) => sameRuntimeCandidate(candidate, right[index])));
}

function sameRuntimeCandidate(left: CandidateRuntimeSnapshot | undefined, right: CandidateRuntimeSnapshot | undefined) {
  if (!left || !right) return false;
  return left.candidateId === right.candidateId
    && left.memberKey === right.memberKey
    && left.kind === right.kind
    && left.available === right.available
    && left.quotaWait === right.quotaWait
    && left.linkedQuotaWait === right.linkedQuotaWait
    && left.balanceWait === right.balanceWait
    && left.capacityWait === right.capacityWait
    && left.dispatchSlots === right.dispatchSlots
    && left.minuteWait === right.minuteWait
    && left.runtimeWait === right.runtimeWait
    && left.nextForNewRequest === right.nextForNewRequest
    && left.selectionRank === right.selectionRank
    && left.resourceHeadroom?.quotaRemainingBasisPoints === right.resourceHeadroom?.quotaRemainingBasisPoints
    && left.resourceHeadroom?.providerCreditsMicroUnits === right.resourceHeadroom?.providerCreditsMicroUnits
    && left.resourceHeadroom?.providerCreditsUnlimited === right.resourceHeadroom?.providerCreditsUnlimited
    && left.activityRevision === right.activityRevision
    && left.runtimeId === right.runtimeId
    && left.inFlight === right.inFlight
    && left.activeRequestCount === right.activeRequestCount
    && left.lastUsedAtMs === right.lastUsedAtMs
    && left.nextRetryAtMs === right.nextRetryAtMs
    && left.halfOpen === right.halfOpen
    && left.allModelsHaveRetry === right.allModelsHaveRetry
    && left.dispatches === right.dispatches
    && sameCounts(left.activeModels, right.activeModels)
    && sameRetries(left.modelRetries, right.modelRetries);
}

function sameCounts(
  left: CandidateRuntimeSnapshot["activeModels"],
  right: CandidateRuntimeSnapshot["activeModels"],
) {
  const leftModels = left ?? [];
  const rightModels = right ?? [];
  if (left === right) return true;
  return leftModels.length === rightModels.length
    && leftModels.every((leftModel, index) => leftModel.model === rightModels[index]?.model
      && leftModel.requestCount === rightModels[index]?.requestCount);
}

function sameRetries(
  left: CandidateRuntimeSnapshot["modelRetries"],
  right: CandidateRuntimeSnapshot["modelRetries"],
) {
  const leftRetries = left ?? [];
  const rightRetries = right ?? [];
  return leftRetries.length === rightRetries.length
    && leftRetries.every((leftRetry, index) => leftRetry.model === rightRetries[index]?.model
      && leftRetry.retryAtMs === rightRetries[index]?.retryAtMs);
}

export function compareRoutingOrder(leftKey: string, rightKey: string, order: ReadonlyMap<string, number>) {
  return (order.get(leftKey) ?? Number.MAX_SAFE_INTEGER) - (order.get(rightKey) ?? Number.MAX_SAFE_INTEGER);
}

export function activeRequestCount(candidate: CandidateRuntimeSnapshot | undefined) {
  return candidate?.activeRequestCount ?? candidate?.inFlight ?? 0;
}

/** Returns only currently active per-model cooldowns in their display order. */
export function upcomingModelRetries(candidate: CandidateRuntimeSnapshot | undefined, nowMs: number) {
  return candidate?.modelRetries?.filter((retry) => retry.retryAtMs > nowMs)
    .sort((left, right) => left.retryAtMs - right.retryAtMs) ?? [];
}

export function compareRuntimeActivity(
  left: { runtimeId?: number | undefined; revision: number },
  right: { runtimeId?: number | undefined; revision: number },
) {
  return (left.runtimeId ?? 0) - (right.runtimeId ?? 0) || left.revision - right.revision;
}

/** A late poll must not resurrect activity already retired by a newer snapshot. */
export function preferNewerRuntimeOrder(currentOrder: CandidateRuntimeSnapshot[], incomingOrder: CandidateRuntimeSnapshot[]) {
  const currentSnapshot = currentOrder[0];
  const incomingSnapshot = incomingOrder[0];
  if (currentSnapshot?.runtimeId == null || currentSnapshot.activityRevision == null
    || incomingSnapshot?.runtimeId == null || incomingSnapshot.activityRevision == null) return incomingOrder;
  return compareRuntimeActivity(
    { runtimeId: currentSnapshot.runtimeId, revision: currentSnapshot.activityRevision },
    { runtimeId: incomingSnapshot.runtimeId, revision: incomingSnapshot.activityRevision },
  ) > 0 ? currentOrder : incomingOrder;
}

type RuntimeInventory = Pick<RuntimeSnapshot, "accounts" | "sources">;
const NO_ACTIVITY = { inFlight: 0, activeRequestCount: 0, activeModels: [] };

/** The renderer's only buffer of events not yet acknowledged by a native read. */
export class RuntimeActivityOverlay {
  private readonly pending = new Map<string, RuntimeActivitySnapshot>();
  private runtimeId = 0;
  private latest: RuntimeActivitySnapshot | undefined;

  reset() {
    this.pending.clear();
    this.runtimeId = 0;
    this.latest = undefined;
  }

  get lastMemberKey() {
    return this.latest?.memberKey ?? null;
  }

  record(activity: RuntimeActivitySnapshot) {
    const runtimeId = activity.runtimeId ?? 0;
    if (!activity.memberKey || runtimeId < this.runtimeId) return false;
    this.advanceRuntime(runtimeId);
    const previous = this.pending.get(activity.candidateId);
    if (previous && activity.revision <= previous.revision) return false;
    // Retain releases too, so a read captured before release cannot revive work.
    this.pending.set(activity.candidateId, activity);
    if (!this.latest || activity.revision > this.latest.revision) this.latest = activity;
    return true;
  }

  acknowledge(order: readonly CandidateRuntimeSnapshot[]) {
    const first = order[0];
    if (!first) return; // An empty, unversioned read cannot acknowledge activity.
    this.advanceRuntime(first.runtimeId ?? 0);
    if (this.pending.size === 0 || (first.runtimeId ?? 0) < this.runtimeId) return;
    const candidates = new Map(order.map((candidate) => [candidate.candidateId, candidate]));
    for (const [id, activity] of this.pending) {
      const match = candidates.get(id);
      const candidate = match?.memberKey === activity.memberKey ? match : undefined;
      const revision = candidate?.activityRevision ?? first.activityRevision;
      if (revision != null ? revision >= activity.revision
        : activeRequestCount(candidate) > 0 && activity.activeRequestCount === 0) {
        this.pending.delete(id);
      }
    }
  }

  project(order: CandidateRuntimeSnapshot[], inventory?: RuntimeInventory) {
    const runtimeId = order[0]?.runtimeId;
    const retired = runtimeId != null && runtimeId < this.runtimeId;
    if (this.pending.size === 0 && !retired) return order;

    const snapshot = {
      runtimeId,
      revision: order.reduce((oldest, candidate) => Math.min(oldest, candidate.activityRevision ?? -1), order.length ? Infinity : -1),
    };
    let invalidateRank = retired;
    for (const activity of this.pending.values()) {
      if (compareRuntimeActivity(activity, snapshot) > 0) {
        invalidateRank = true;
        break;
      }
    }
    const matched = inventory ? new Set<string>() : undefined;
    let changed = false;
    const projected = order.map((candidate) => {
      const event = this.pending.get(candidate.candidateId);
      const matching = event?.memberKey === candidate.memberKey ? event : undefined;
      if (matching) matched?.add(candidate.candidateId);
      const activity = matching && compareRuntimeActivity(matching, {
        runtimeId: candidate.runtimeId, revision: candidate.activityRevision ?? -1,
      }) > 0 ? matching : retired ? NO_ACTIVITY : undefined;
      const resetRank = invalidateRank && (candidate.nextForNewRequest || candidate.selectionRank != null);
      const updateCounts = activity && (activity.inFlight !== candidate.inFlight
        || activity.activeRequestCount !== activeRequestCount(candidate)
        || !sameCounts(candidate.activeModels, activity.activeModels));
      if (!resetRank && !updateCounts) return candidate;
      changed = true;
      return {
        ...candidate,
        ...(resetRank ? { nextForNewRequest: false, selectionRank: null } : {}),
        ...(updateCounts ? { inFlight: activity.inFlight, activeRequestCount: activity.activeRequestCount, activeModels: activity.activeModels } : {}),
      };
    });

    if (inventory) {
      let owners: Map<string, CandidateRuntimeSnapshot["kind"]> | undefined;
      for (const event of this.pending.values()) {
        if (matched?.has(event.candidateId) || (event.activeRequestCount <= 0 && event.inFlight <= 0)
          || compareRuntimeActivity(event, snapshot) <= 0) continue;
        owners ??= pooledRuntimeOwners(inventory);
        const kind = owners.get(event.memberKey);
        if (!kind) continue;
        const { candidateId, memberKey, runtimeId, inFlight, activeRequestCount, activeModels } = event;
        // Observed work can precede a route snapshot; it cannot grant readiness.
        projected.push({ candidateId, memberKey, kind, inFlight, activeRequestCount, activeModels, available: false,
          ...(runtimeId == null ? {} : { runtimeId }),
          lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false, dispatches: 0 });
        changed = true;
      }
    }
    // Preserve the scheduler's active-first grouping without moving idle ties.
    return changed
      ? projected.sort((left, right) => Number(activeRequestCount(right) > 0) - Number(activeRequestCount(left) > 0))
      : order;
  }

  private advanceRuntime(runtimeId: number) {
    if (runtimeId <= this.runtimeId) return;
    this.reset();
    this.runtimeId = runtimeId;
  }
}

function pooledRuntimeOwners(inventory: RuntimeInventory) {
  const owners = new Map<string, CandidateRuntimeSnapshot["kind"]>();
  for (const { id, inPool, routeInactive } of inventory.accounts) {
    if (inPool && !routeInactive) owners.set(poolMemberKey({ kind: "account", id }), "oauth_account");
  }
  for (const { id, inPool } of inventory.sources) {
    if (inPool) owners.set(poolMemberKey({ kind: "source", id }), "api_source");
  }
  return owners;
}

export function activeModelCounts(candidates: Iterable<Pick<CandidateRuntimeSnapshot, "activeModels">>) {
  const requestCountsByModel = new Map<string, { model: string; requestCount: number }>();
  for (const candidate of candidates) {
    for (const activeModel of candidate.activeModels ?? []) {
      if (!activeModel.model || activeModel.requestCount <= 0) continue;
      const key = modelIdKey(activeModel.model);
      const existingModel = requestCountsByModel.get(key);
      if (existingModel) existingModel.requestCount += activeModel.requestCount;
      else requestCountsByModel.set(key, { model: activeModel.model, requestCount: activeModel.requestCount });
    }
  }
  return [...requestCountsByModel.values()].sort((left, right) =>
    right.requestCount - left.requestCount || left.model.localeCompare(right.model),
  );
}
