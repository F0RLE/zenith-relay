import { useCallback, useEffect, useRef, useState } from "react";
import { sameSnapshot } from "@shared/collections/sameSnapshot";
import { ControlError, observeControl, shouldDiscardReadSnapshot } from "@/api/control";
import { readFailure } from "@/features/changeFailure";
import type { MessageKey } from "@/i18n/types";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { rememberRead, useWorkspaceReads } from "@/features/app/WorkspaceReads";
import { useControlEdits } from "../models/useControlEdits";

type InventoryReadOptions = {
  active?: boolean;
  pollMs?: number | undefined;
  cacheKey?: string;
  retainOnRejection?: boolean;
};

export function useOwnerInventory<T>(read: (signal: AbortSignal) => Promise<T>, {
  active = true, pollMs, cacheKey, retainOnRejection = false,
}: InventoryReadOptions = {}) {
  const reads = useWorkspaceReads();
  const [inventory, setInventory] = useState<T | undefined>(() =>
    cacheKey === undefined ? undefined : reads?.get(cacheKey) as T | undefined);
  const [refreshing, setRefreshing] = useState(false);
  const [readError, setReadError] = useState<{ key: MessageKey; cause?: ControlError | undefined }>();
  const acknowledged = useRef(false);
  const { gate, reload, busy, refresh, startWrite, finishWrite } = useControlEdits(setRefreshing);
  const forgetCached = useCallback(() => {
    if (cacheKey !== undefined) reads?.delete(cacheKey);
  }, [reads, cacheKey]);
  const acceptSnapshot = useCallback((snapshot: T) => {
    if (cacheKey !== undefined) rememberRead(reads, cacheKey, snapshot);
    setInventory(previous => sameSnapshot(previous, snapshot) ? previous : snapshot);
    acknowledged.current = false;
    setReadError(undefined);
    setRefreshing(false);
  }, [reads, cacheKey]);

  useEffect(() => {
    if (!active) return;
    return observeControl(read, acceptSnapshot, error => {
      if (redirectOnOwnerUnauthorized(error)) return;
      if (!retainOnRejection && shouldDiscardReadSnapshot(error)) {
        forgetCached();
        setInventory(undefined);
      }
      setReadError({ key: acknowledged.current ? "change.stale" : readFailure(error),
        cause: error instanceof ControlError ? error : undefined });
      setRefreshing(false);
    }, { gate, pollMs });
  }, [active, read, acceptSnapshot, forgetCached, retainOnRejection, gate, pollMs, reload]);

  const refreshSaved = useCallback(() => {
    acknowledged.current = true;
    refresh();
  }, [refresh]);
  return { inventory, unavailable: !!readError, readError, refreshing, reload, busy, refresh, refreshSaved,
    startWrite, finishWrite, acceptSnapshot, forgetCached };
}
