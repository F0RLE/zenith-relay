export type CandidateRuntimeSnapshot = {
  candidateId: string;
  memberKey: string;
  kind: "api_source" | "oauth_account";
  available: boolean;
  /** Runtime quota/rate wait, distinct from unavailable credentials or routes. */
  quotaWait?: boolean;
  linkedQuotaWait?: boolean;
  /** Payment action is required; waiting for a rate-limit reset will not help. */
  balanceWait?: boolean;
  capacityWait?: boolean;
  dispatchSlots?: number;
  minuteWait?: boolean;
  runtimeWait?: boolean;
  nextForNewRequest?: boolean;
  /** Common scheduler fallback preference; absent when model routes disagree. */
  selectionRank?: number | null;
  /** Fresh quota/credit evidence from the scheduler; absent on older runtimes. */
  resourceHeadroom?: {
    quotaRemainingBasisPoints: number | null;
    providerCreditsMicroUnits: number | null;
    providerCreditsUnlimited: boolean;
  } | null;
  activityRevision?: number;
  runtimeId?: number;
  inFlight: number;
  activeRequestCount?: number;
  activeModels?: Array<{
    model: string;
    requestCount: number;
  }>;
  modelRetries?: Array<{
    model: string;
    retryAtMs: number;
  }>;
  allModelsHaveRetry?: boolean;
  lastUsedAtMs: number | null;
  nextRetryAtMs: number | null;
  halfOpen: boolean;
  dispatches: number;
};

export type RuntimeActivitySnapshot = {
  runtimeId?: number;
  revision: number;
  candidateId: string;
  memberKey: string;
  inFlight: number;
  activeRequestCount: number;
  activeModels: Array<{
    model: string;
    requestCount: number;
  }>;
};

export type WakeTask = {
  id: string;
  enabled: boolean;
  accountSelector: { kind: "all_eligible" } | { kind: "account_ids" | "tags"; values: string[] };
  windowKinds: Array<"primary" | "secondary">;
  modelPolicy: { kind: "lightest_supported" } | { kind: "explicit"; value: string };
  trigger: { kind: "quota_full" } | { kind: "weekly" };
  weeklyResetRemainingBasisPoints?: number | null;
  executionPolicy: "automatic" | "require_confirmation";
  jitterSeconds: number;
  maxAttemptsPerCycle: number;
  createdAtMs: number;
  updatedAtMs: number;
};

export type WakeAutomationInput = Pick<WakeTask,
  "enabled" | "accountSelector" | "modelPolicy" | "trigger" | "weeklyResetRemainingBasisPoints" | "jitterSeconds" | "maxAttemptsPerCycle"
>;

export type WakeHistory = {
  taskId: string;
  accountId: string;
  windowKind: "primary" | "secondary";
  trigger?: WakeTask["trigger"];
  modelId: string | null;
  outcome: string;
  startedAtMs: number;
  completedAtMs: number;
  errorCode: string | null;
};
