import { useCallback, useEffect, useRef, useState } from "react";
import { relayCommands } from "@/features/relay/api/commands";
import type { ProxyCheckResult } from "@/features/relay/api/types";
import type { ProxyCheckState } from "./proxyStorageModel";

export type ProxyChecks = ReturnType<typeof useProxyChecks>;

/** Tracks pending checks; saved diagnostics come from the proxy pool. */
export function useProxyChecks(resetKey: string) {
  const [checks, setChecks] = useState<Record<string, ProxyCheckState>>({});
  const generation = useRef(0);
  const inFlight = useRef(new Set<string>());
  useEffect(() => {
    generation.current += 1;
    inFlight.current.clear();
    setChecks({});
    return () => { generation.current += 1; };
  }, [resetKey]);

  const check = useCallback(async (proxyId: string) => {
    if (inFlight.current.has(proxyId)) return;
    const generationAtStart = generation.current;
    inFlight.current.add(proxyId);
    setChecks((previousChecks) => ({ ...previousChecks, [proxyId]: { ...previousChecks[proxyId], pending: true } }));
    let proxyCheckResult: ProxyCheckResult;
    try {
      proxyCheckResult = await relayCommands.checkStoredProxy(proxyId);
    } catch {
      proxyCheckResult = { proxyId, checkedAtMs: Date.now(), elapsedMs: 0, ip: null, countryCode: null, errorCode: "proxy_check_unavailable" };
    }
    if (generationAtStart !== generation.current) return;
    inFlight.current.delete(proxyId);
    setChecks((previousChecks) => ({ ...previousChecks, [proxyId]: { pending: false, result: proxyCheckResult } }));
  }, []);

  return { checks, check };
}
