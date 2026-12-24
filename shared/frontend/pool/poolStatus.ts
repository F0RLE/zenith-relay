import type { AccountDisplayStatus } from "../connections/connectionStatus";

/** Display groups, not an admission decision or a dispatch order. */
export const poolMemberStatuses = ["rotation", "waiting", "error", "disabled"] as const;
export type PoolMemberStatus = typeof poolMemberStatuses[number];
export type PoolStatusCounts = { rotation: number; waiting: number; quotaWait: number; errors: number; disabled: number };

export function poolStatusGroup(status: AccountDisplayStatus | PoolMemberStatus): PoolMemberStatus {
  switch (status) {
    case "quotaWait":
    case "busy":
    case "cooldown": return "waiting";
    case "unavailable":
    case "paymentRequired": return "error";
    case "draining": return "disabled";
    default: return status;
  }
}

export function poolStatusRank(status: AccountDisplayStatus | PoolMemberStatus | undefined) {
  return status ? poolMemberStatuses.indexOf(poolStatusGroup(status)) : poolMemberStatuses.length;
}

const tones = { rotation: "ready", waiting: "warning", error: "error", disabled: "disabled" } as const;
export function operationalStatusTone(status: AccountDisplayStatus | PoolMemberStatus) {
  return tones[poolStatusGroup(status)];
}

export function poolStatusCounts<T>(
  members: Iterable<T>,
  describe: (member: T) => { status: AccountDisplayStatus | PoolMemberStatus; hasError?: boolean },
  initial?: PoolStatusCounts,
): PoolStatusCounts {
  const counts = initial ? { ...initial } : { rotation: 0, waiting: 0, quotaWait: 0, errors: 0, disabled: 0 };
  for (const member of members) {
    const { status, hasError } = describe(member);
    const group = poolStatusGroup(status);
    if (group !== "error") counts[group]++;
    if (status === "quotaWait") counts.quotaWait++;
    // A monitoring failure can coexist with a usable route. Never count it twice.
    if (group === "error" || hasError) counts.errors++;
  }
  return counts;
}
