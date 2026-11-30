import type { PoolRoutingMode } from "../../../../../../../shared/frontend/poolRotation";
export type { PoolRoutingMember, PoolRoutingMode, PoolRoutingPolicy } from "../../../../../../../shared/frontend/poolRotation";

export type RotationPreset = "recommended" | "even" | "accounts_first";
export type PoolRotationView = {
  inventoryRevision?: number;
  preset: RotationPreset | null;
  memberOrder: string[];
  memberStatuses?: Record<string, import("./common").OperationalStatus>;
};
export type PoolRoutingEdit =
  | { type: "mode"; mode: PoolRoutingMode }
  | { type: "preset"; preset: RotationPreset }
  | { type: "move"; member: string; target: string; placement: "before" | "after" }
  | { type: "member"; member: string; field: "weight" | "maxConcurrency"; value: number };
