export type PoolRoutingMode = "automatic" | "subscription_expiry" | "round_robin" | "weighted_round_robin" | "failover";
export type PoolRoutingMember = {
  kind: "account" | "source";
  id: string;
  weight: number;
  maxConcurrency: number;
  requestsPerMinute?: number;
};
export const rotationPressures = ["minute", "source", "account", "provider", "server", "proxy", "queue", "probe"] as const;
export type RotationPressure = (typeof rotationPressures)[number];
export type RotationLoad = { active: number; slots: number; pressure?: RotationPressure };
export const poolSupplyOptions = ["mixed", "accounts_only", "quota_fallback", "api_only"] as const;
export type PoolSupply = (typeof poolSupplyOptions)[number];
export type PoolRoutingPolicy = {
  version: 3;
  mode: PoolRoutingMode;
  supply?: PoolSupply;
  conservative?: boolean;
  members: PoolRoutingMember[];
};

export const poolMemberControlBounds = {
  weight: { min: 1, max: 100 },
  maxConcurrency: { min: 0, max: 1024 },
  requestsPerMinute: { min: 0, max: 1_000_000 },
} as const;
export type PoolMemberControl = keyof typeof poolMemberControlBounds;

export type RotationEdit =
  | { type: "mode"; mode: PoolRoutingMode }
  | { type: "move"; member: string; target: string; placement: "before" | "after" }
  | { type: "member"; member: string; field: PoolMemberControl; value: number };

export type RotationCapabilities = {
  strategies: Record<PoolRotationStrategy, "enabled" | "disabled" | "hidden">;
  requestShares: boolean;
  concurrencyLimits: boolean;
  minuteLimits: boolean;
};

export function boundPoolMemberControl(field: PoolMemberControl, value: number): number | undefined {
  if (!Number.isFinite(value)) return undefined;
  const { min, max } = poolMemberControlBounds[field];
  return Math.min(max, Math.max(min, Math.trunc(value)));
}

export function isPoolMemberControlValue(field: PoolMemberControl, value: unknown): value is number {
  const { min, max } = poolMemberControlBounds[field];
  return typeof value === "number" && Number.isInteger(value) && value >= min && value <= max;
}

export function poolMemberKey(member: Pick<PoolRoutingMember, "kind" | "id">) {
  return `${member.kind}:${member.id}`;
}

export type PoolRotationStrategy = Exclude<PoolRoutingMode, "weighted_round_robin">;

const strategyNames = {
  automatic: "automatic",
  subscription_expiry: "subscriptionExpiry",
  round_robin: "roundRobin",
  failover: "failover",
} as const satisfies Record<PoolRotationStrategy, string>;

export const rotationStrategies: readonly PoolRotationStrategy[] = Object.keys(strategyNames) as PoolRotationStrategy[];

export function rotationModeName(mode: PoolRoutingMode) {
  return strategyNames[mode === "weighted_round_robin" ? "round_robin" : mode];
}

export function usesManualOrder(mode: PoolRoutingMode) {
  return mode === "round_robin" || mode === "weighted_round_robin" || mode === "failover";
}

export function usesRequestShares(mode: PoolRoutingMode) {
  return !usesManualOrder(mode) || mode === "weighted_round_robin";
}

export function rotationChoiceIndex(key: string, position: number, count: number): number | undefined {
  if (count === 0) return undefined;
  switch (key) {
    case "Home": return 0;
    case "End": return count - 1;
    case "ArrowLeft":
    case "ArrowUp": return (position - 1 + count) % count;
    case "ArrowRight":
    case "ArrowDown": return (position + 1) % count;
    default: return undefined;
  }
}

export function rotationMove(rows: readonly PoolRoutingMember[], from: number, to: number): RotationEdit | undefined {
  const member = rows[from];
  const target = rows[to];
  if (!member || !target || from === to) return;
  return { type: "move", member: poolMemberKey(member), target: poolMemberKey(target), placement: from < to ? "after" : "before" };
}
