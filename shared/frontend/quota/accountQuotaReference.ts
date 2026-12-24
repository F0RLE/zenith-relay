import type { AccountSignInMethod } from "../accounts/sign-in/accountSignInMethods";
import type { AccountQuotaLimitControl, QuotaSnapshot, QuotaWindow } from "./quota";
import { hasBaseQuotaCounters, quotaDisplayWindows } from "./quotaFormatting";

// Display freshness only; mirrors the core's default QUOTA_STALE_AFTER_MS.
export const quotaObservationMaxAgeMs = 20 * 60_000;

type MonitoredQuota = Pick<QuotaSnapshot, "primary" | "secondary" | "supplemental" | "limitReached" | "error">;

/** A reported limit still belongs to the route, but it is not a meter. */
export function needsLinkedQuota(method: AccountSignInMethod | undefined, quota: MonitoredQuota) {
  return method === "siwc" && !hasBaseQuotaCounters(quota);
}

export function hasOwnQuotaMonitoring(method: AccountSignInMethod | undefined, quota: MonitoredQuota) {
  return quota.limitReached || !needsLinkedQuota(method, quota);
}

/** SIWC cannot poll quota. Discard only an obsolete poll error and its exact copy, never a reader or route failure. */
export function accountQuotaMonitoring(method: AccountSignInMethod | undefined, quota: MonitoredQuota, lastErrorCode?: string | null) {
  const own = hasOwnQuotaMonitoring(method, quota);
  const saved = quota.error?.code.trim();
  const accountCode = lastErrorCode?.trim();
  const ignoredPoll = !own && !!saved?.startsWith("quota_");
  return {
    own, ignoredPoll, error: ignoredPoll ? null : quota.error,
    accountCode: ignoredPoll && accountCode === saved ? undefined : accountCode,
  };
}

export function exhaustedQuotaWindows(quota: Pick<QuotaSnapshot, "primary" | "secondary">) {
  return [quota.primary, quota.secondary].filter((window): window is QuotaWindow => window?.availableBasisPoints === 0);
}

export type AccountQuotaReference = {
  method: AccountSignInMethod | null;
  quota: Pick<QuotaSnapshot, "primary" | "secondary" | "supplemental" | "error">;
  subscriptionUntilMs: number | null;
  failed?: boolean;
  pending?: boolean;
};

export function metadataObservation(timestamps: readonly (number | null | undefined)[], deadlines: readonly (number | null | undefined)[]) {
  const observedAtMs = timestamps.length && timestamps.every((time) => time != null && Number.isFinite(time) && time > 0 && time <= 8.64e15)
    ? Math.min(...timestamps as number[]) : null;
  const latestObservedAtMs = observedAtMs == null ? null : Math.max(...timestamps as number[]);
  const staleAtMs = observedAtMs == null ? null : Math.min(observedAtMs + quotaObservationMaxAgeMs,
    ...deadlines.filter((time): time is number => time != null && Number.isFinite(time)));
  return { observedAtMs, latestObservedAtMs, staleAtMs };
}

export function quotaReferenceObservation(source: AccountQuotaReference) {
  const windows = quotaDisplayWindows(source.quota);
  return metadataObservation(windows.map(({ window }) => window.observedAtMs),
    [source.subscriptionUntilMs, ...windows.map(({ window }) => window.resetAtMs)]);
}

/** A fresh zero can outlive another window. Wake for each observation, not only the oldest. */
export function quotaBoundaries(quota: Pick<QuotaSnapshot, "primary" | "secondary" | "supplemental" | "updatedAtMs">,
  subscriptionUntilMs: number | null) {
  const windows = [quota.primary, quota.secondary, ...(quota.supplemental ?? []).map(entry => entry.window)];
  return [subscriptionUntilMs, quota.updatedAtMs, quota.updatedAtMs && quota.updatedAtMs + quotaObservationMaxAgeMs,
    ...windows.flatMap(window => window ? [window.observedAtMs, window.observedAtMs + quotaObservationMaxAgeMs, window.resetAtMs] : [])];
}

export function metadataIsStale({ latestObservedAtMs, staleAtMs }: ReturnType<typeof metadataObservation>, nowMs: number) {
  return latestObservedAtMs == null || latestObservedAtMs > nowMs || staleAtMs == null || nowMs >= staleAtMs;
}

export function quotaReferenceIsStale(source: AccountQuotaReference, nowMs: number, observation = quotaReferenceObservation(source)) {
  return !!(source.failed || source.pending || source.quota.error) || metadataIsStale(observation, nowMs);
}

function freshZero(window: QuotaWindow, nowMs: number) {
  return window.observedAtMs > 0 && window.observedAtMs <= nowMs && nowMs < window.observedAtMs + quotaObservationMaxAgeMs
    && (window.resetAtMs == null || nowMs < window.resetAtMs);
}

/** Only label a shared window after the caller has verified the Excel source. */
export function sharedQuotaWaitLabel(quota: Pick<QuotaSnapshot, "primary" | "secondary">, nowMs: number) {
  const durations = exhaustedQuotaWindows(quota).filter(window => freshZero(window, nowMs)).map(window => window.windowMinutes);
  if (!durations.length) return null;
  const short = durations.includes(300);
  const week = durations.includes(10_080);
  if (short && week) return "sharedQuotaBoth";
  if (short) return "sharedQuotaFiveHours";
  if (week) return "sharedQuotaWeek";
  return "sharedQuotaWait";
}

export function quotaZeroState(quota: Pick<QuotaSnapshot, "primary" | "secondary">, subscriptionUntilMs: number | null, nowMs: number) {
  const windows = exhaustedQuotaWindows(quota);
  if (!windows.length) return null;
  const fresh = (subscriptionUntilMs == null || nowMs < subscriptionUntilMs) && windows.some(window => freshZero(window, nowMs));
  return fresh ? "fresh" : "stale";
}

function hasFreshExcelZero(source: AccountQuotaReference, nowMs: number) {
  return source.method === "excel_bps" && !source.failed && !source.quota.error
    && quotaZeroState(source.quota, source.subscriptionUntilMs, nowMs) === "fresh";
}

/** Keep both windows on one eligible reader. A live cap pins its source. */
export function selectQuotaReference<T>(
  readers: readonly T[], controls: readonly AccountQuotaLimitControl[] | undefined, nowMs: number,
  project: (reader: T) => (AccountQuotaReference & { pinned: boolean }) | undefined,
) {
  const confirmed = controls?.some(control => (control.confirmedUntilMs ?? 0) > nowMs);
  let best: { source: T; reference: AccountQuotaReference } | undefined;
  for (const source of readers) {
    const reference = project(source);
    if (!reference || !hasBaseQuotaCounters(reference.quota)) continue;
    if (confirmed && reference.pinned) return { source, reference };
    if (!best || prefersQuotaReference(reference, best.reference, nowMs)) best = { source, reference };
  }
  return best;
}

/** A fresh Excel zero is authoritative even if its other window is stale. */
export function prefersQuotaReference(next: AccountQuotaReference, current: AccountQuotaReference, nowMs: number) {
  const nextZero = hasFreshExcelZero(next, nowMs);
  const currentZero = hasFreshExcelZero(current, nowMs);
  if (nextZero !== currentZero) return nextZero;
  const nextObservation = quotaReferenceObservation(next);
  const currentObservation = quotaReferenceObservation(current);
  const nextStale = quotaReferenceIsStale(next, nowMs, nextObservation);
  const currentStale = quotaReferenceIsStale(current, nowMs, currentObservation);
  if (nextStale !== currentStale) return !nextStale;
  const nextIsExcel = next.method === "excel_bps";
  const currentIsExcel = current.method === "excel_bps";
  if (!nextStale && nextIsExcel !== currentIsExcel) return nextIsExcel;
  return (nextObservation.observedAtMs ?? 0) > (currentObservation.observedAtMs ?? 0);
}
