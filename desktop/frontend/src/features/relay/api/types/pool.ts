import type { PoolSupply, RotationEdit } from "@shared/pool/poolRotation";
export type { PoolRoutingMember, PoolRoutingMode, PoolRoutingPolicy } from "@shared/pool/poolRotation";

export type RotationPreset = "recommended" | "even" | "accounts_first";
export type PoolRotationView = {
  inventoryRevision?: number;
  queuedRequests?: number;
  preset: RotationPreset | null;
  memberOrder: string[];
  memberStatuses?: Record<string, import("./common").OperationalStatus>;
};
export type PoolRoutingEdit = RotationEdit | { type: "supply"; supply: PoolSupply } | { type: "preset"; preset: RotationPreset };
