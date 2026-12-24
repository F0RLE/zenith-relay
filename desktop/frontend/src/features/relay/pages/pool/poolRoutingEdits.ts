import { relayCommands } from "@/features/relay/api/commands";
import type { PoolRoutingEdit, PoolRoutingPolicy, RelayMode } from "@/features/relay/api/types";

export function supportsRotationEditing(policy: PoolRoutingPolicy | undefined, features: readonly string[]): policy is PoolRoutingPolicy {
  return policy != null && policy.version === 3 && features.includes("rotation_v3") && features.includes("rotation_edits");
}

const readRoutingRuntime = (mode: RelayMode) => mode === "local" ? relayCommands.localState() : Promise.resolve(null);

export async function persistPoolRoutingEdits(mode: RelayMode, edits: readonly PoolRoutingEdit[]) {
  for (let attempt = 0; ; attempt += 1) {
    const runtime = await readRoutingRuntime(mode);
    const currentPolicy = runtime?.gateway.poolRouting;
    if (!runtime || !supportsRotationEditing(currentPolicy, runtime.capabilities.features)) throw { code: "pool_routing_unavailable" };
    try {
      await relayCommands.editRouting(edits, currentPolicy);
    } catch (error) {
      const conflict = typeof error === "object" && error !== null && "code" in error
        && (error.code === "conflict" || error.code === "pool_routing_conflict");
      if (!conflict || attempt >= 2) throw error;
      continue;
    }
    // The write is confirmed. The shared snapshot can still recover a missing readback.
    const saved = await readRoutingRuntime(mode).catch(() => null);
    if (!saved?.gateway.poolRouting || !saved.gateway.poolRotation) return null;
    return { policy: saved.gateway.poolRouting, rotation: saved.gateway.poolRotation };
  }
}
