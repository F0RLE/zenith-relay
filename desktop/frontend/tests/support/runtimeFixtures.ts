import type { CandidateRuntimeSnapshot, RuntimeActivitySnapshot } from "@/features/relay/api/types";
import { RuntimeActivityOverlay } from "@/features/relay/routingOrder";

export function activityOverlay(...events: RuntimeActivitySnapshot[]) {
  const activity = new RuntimeActivityOverlay();
  for (const event of events) activity.record(event);
  return activity;
}

export function runtimeCandidate(
  memberKey: `${"account" | "source"}:${string}`,
  overrides: Partial<CandidateRuntimeSnapshot> = {},
): CandidateRuntimeSnapshot {
  return {
    candidateId: memberKey.slice(memberKey.indexOf(":") + 1),
    memberKey,
    kind: memberKey.startsWith("account:") ? "oauth_account" : "api_source",
    available: true,
    inFlight: 0,
    activeRequestCount: 0,
    dispatches: 0,
    lastUsedAtMs: null,
    nextRetryAtMs: null,
    halfOpen: false,
    ...overrides,
  };
}
