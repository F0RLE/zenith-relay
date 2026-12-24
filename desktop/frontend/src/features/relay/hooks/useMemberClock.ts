import { useMemo } from "react";
import { useRelativeTimeClock } from "@shared/hooks/useRelativeTimeClock";
import { accountMetadataDeadlines } from "../accountRoutes";
import type { AccountSummary, CandidateRuntimeSnapshot } from "../api/types";

export function useMemberClock(routes: readonly AccountSummary[] | undefined, state: CandidateRuntimeSnapshot | undefined) {
  const boundaries = useMemo(() => accountMetadataDeadlines(routes), [routes]);
  return useRelativeTimeClock([state?.nextRetryAtMs, ...(state?.modelRetries ?? []).map(retry => retry.retryAtMs)], boundaries);
}
