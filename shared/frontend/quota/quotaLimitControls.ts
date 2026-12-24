import { fullQuotaBasisPoints, type AccountQuotaLimitControl } from "./quota";

export type VisibleQuotaLimit = Pick<AccountQuotaLimitControl, "window" | "slot" | "basisPoints"> & {
  fresh: boolean;
};

export function visibleQuotaLimit(control: AccountQuotaLimitControl, sourceMatches: boolean, nowMs: number): VisibleQuotaLimit | undefined {
  const { window, slot, basisPoints, confirmedUntilMs } = control;
  const fresh = sourceMatches && (confirmedUntilMs ?? 0) > nowMs;
  if (!fresh && basisPoints === fullQuotaBasisPoints) return undefined;
  return { window, basisPoints, fresh, ...(sourceMatches && slot ? { slot } : {}) };
}

type QuotaSlot = Pick<AccountQuotaLimitControl, "slot">;

/** Only a base window with the confirmed slot can carry its cap. */
export function matchQuotaLimitControls<Window extends QuotaSlot, Limit extends QuotaSlot>(
  windows: readonly Window[], limits: readonly Limit[],
) {
  const reported = windows.map(window => ({
    ...window,
    limit: window.slot ? limits.find(limit => limit.slot === window.slot) : undefined,
  }));
  const detached = limits.filter(limit => !reported.some(window => window.limit === limit));
  return { reported, detached };
}
