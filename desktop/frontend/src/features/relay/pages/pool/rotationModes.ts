import type { PoolRoutingPolicy } from "../../api/types";
export { rotationModeName, rotationStrategies, usesManualOrder, usesRequestShares, type PoolRotationStrategy } from "../../../../../../../shared/frontend/poolRotation";

export function supportsRotationEditing(policy: PoolRoutingPolicy | undefined, features: readonly string[]): policy is PoolRoutingPolicy {
  return policy != null && policy.version === 3 && features.includes("rotation_v3") && features.includes("rotation_edits");
}
