import { fullQuotaBasisPoints, quotaLimitStep } from "../../../../../shared/frontend/quota";
import type { OwnerConnection } from "./model";
import { previewMethodForRoute } from "./previewAccounts";

// Same freshness window as the Relay Core scheduler.
const quotaStaleAfterMs = 20 * 60 * 1_000;

const windows = [{ id: "fiveHours", minutes: 300 }, { id: "week", minutes: 10_080 }] as const;
export type PreviewQuotaWindow = (typeof windows)[number]["id"];
export type PreviewQuotaLimits = Partial<Record<PreviewQuotaWindow, number>>;
export type PreviewQuotaControl = { slot: "primary" | "secondary"; id: PreviewQuotaWindow; limit: number; remaining: number };

function validBasisPoints(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0 && value <= fullQuotaBasisPoints;
}

export function previewQuotaControls(connection: OwnerConnection, nowMs: number): PreviewQuotaControl[] {
  const { account, previewQuotaMethod } = connection;
  if (connection.kind !== "account" || connection.trashed || !Number.isSafeInteger(nowMs)
      || !previewQuotaMethod || previewMethodForRoute(account?.route) !== previewQuotaMethod
      || account?.quotaStatus !== "updated") return [];

  return windows.flatMap(({ id, minutes }) => {
    const slots = (["primary", "secondary"] as const).filter(slot => account.quota[slot]?.windowMinutes === minutes);
    const slot = slots.length === 1 ? slots[0] : undefined;
    const window = slot && account.quota[slot];
    if (!slot || !window || !validBasisPoints(window.availableBasisPoints) || !Number.isSafeInteger(window.observedAtMs)
        || window.observedAtMs <= 0 || window.observedAtMs > nowMs || nowMs - window.observedAtMs > quotaStaleAfterMs
        || window.resetAtMs == null || !Number.isSafeInteger(window.resetAtMs) || window.resetAtMs <= nowMs
        || window.windowStartMs != null && window.windowStartMs > window.observedAtMs) return [];
    return [{ slot, id, limit: connection.previewQuotaLimits?.[id] ?? fullQuotaBasisPoints, remaining: window.availableBasisPoints }];
  });
}

export function setPreviewQuotaLimit(connection: OwnerConnection, id: PreviewQuotaWindow, limit: number, nowMs: number): OwnerConnection {
  if (!validBasisPoints(limit) || limit % quotaLimitStep !== 0) return connection;
  const control = previewQuotaControls(connection, nowMs).find(window => window.id === id);
  if (!control || control.limit === limit) return connection;
  const values = { ...connection.previewQuotaLimits };
  if (limit === fullQuotaBasisPoints) delete values[id];
  else values[id] = limit;
  return { ...connection, previewQuotaLimits: values };
}
