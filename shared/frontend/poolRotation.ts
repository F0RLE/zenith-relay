export type PoolRoutingMode = "automatic" | "subscription_expiry" | "round_robin" | "weighted_round_robin" | "failover";
export type PoolRoutingMember = {
  kind: "account" | "source";
  id: string;
  weight: number;
  maxConcurrency: number;
};
export type PoolRoutingPolicy = {
  version: 3;
  mode: PoolRoutingMode;
  members: PoolRoutingMember[];
};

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
