import { useEffect, useRef, useState } from "react";
import type { PoolRoutingEdit, PoolRoutingPolicy } from "@/features/relay/api/types";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { persistPoolRoutingEdits, supportsRotationEditing } from "./poolRoutingEdits";

const EMPTY_POLICY: PoolRoutingPolicy = { version: 3, mode: "automatic", members: [] };
const READBACK_FAILED = "errors.pool_routing_readback_failed";

export function usePoolRoutingEditor(onClose: () => void) {
  const { mode, runtime, runtimeRevision, perform } = useRelayState();
  const currentPolicy = runtime?.gateway.poolRouting;
  const currentRotation = runtime?.gateway.poolRotation;
  const staleRevision = useRef<number | undefined>(undefined);
  const pending = useRef<PoolRoutingEdit[]>([]);
  const task = useRef<Promise<boolean> | null>(null);
  const mounted = useRef(true);
  const [view, setView] = useState({ policy: currentPolicy ?? EMPTY_POLICY, rotation: currentRotation });
  const [requestedMode, setRequestedMode] = useState<PoolRoutingPolicy["mode"]>();
  const [saving, setSaving] = useState(false);
  const [errorKey, setErrorKey] = useState<string | null>(null);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  useEffect(() => {
    if (pending.current.length || task.current) return;
    // A queued write may have advanced the shared revision since the first click.
    // Pin the last confirmed read until a newer snapshot actually arrives.
    if (errorKey === READBACK_FAILED) {
      staleRevision.current ??= runtimeRevision;
      if (staleRevision.current === runtimeRevision) return;
      setErrorKey(null);
    }
    setView(previous => (currentRotation?.inventoryRevision ?? 0) < (previous.rotation?.inventoryRevision ?? 0)
      ? previous : { policy: currentPolicy ?? EMPTY_POLICY, rotation: currentRotation });
  }, [currentPolicy, currentRotation, runtimeRevision, saving, errorKey]);

  const edit = (change: PoolRoutingEdit) => {
    if (!supportsRotationEditing(currentPolicy, runtime?.capabilities.features ?? [])) return;
    pending.current.push(change);
    // A second click can return to the acknowledged mode before the first write finishes.
    if (change.type === "mode") setRequestedMode(change.mode);
    setErrorKey(null);
    if (task.current) return;
    setSaving(true);
    task.current = (async () => {
      while (pending.current.length && mounted.current) {
        const batch = [...pending.current];
        let acknowledged = false;
        const ok = await perform("routing-policy", async () => {
          const saved = await persistPoolRoutingEdits(mode, batch);
          acknowledged = true;
          pending.current.splice(0, batch.length);
          if (saved && mounted.current) setView(saved);
        }, undefined, { reportError: false, refreshOnError: true, onError: (error, key) => {
          staleRevision.current = undefined;
          if (mounted.current) setErrorKey(acknowledged ? READBACK_FAILED
            : error.code === "conflict" || error.code === "pool_routing_conflict" ? "pool.routingChanged" : key);
        } });
        // Wait for the shared snapshot before closing, but a display read
        // failure after acknowledgement must not discard later edits.
        if (!ok && !acknowledged) {
          pending.current = [];
          return false;
        }
        if (!ok && !pending.current.length) return false;
        if (ok && mounted.current) setErrorKey(null);
      }
      return true;
    })().finally(() => {
      task.current = null;
      if (mounted.current) {
        setRequestedMode(undefined);
        setSaving(false);
      }
    });
  };

  const close = async () => {
    const ok = await task.current;
    if (ok !== false && mounted.current) onClose();
  };
  const policy = requestedMode ? { ...view.policy, mode: requestedMode } : view.policy;
  return { policy, memberOrder: view.rotation?.memberOrder, edit, saving, errorKey, available: supportsRotationEditing(currentPolicy, runtime?.capabilities.features ?? []), close };
}
