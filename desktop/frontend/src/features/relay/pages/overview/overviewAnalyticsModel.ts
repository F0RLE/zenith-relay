import type { LocalUsagePage, UsageBucket, UsageTotals } from "../../api/types";
import { emptyUsageTotals, isUsageTotals } from "../../usageTotals";

export type Range = "today" | "week" | "month";
export type AnalyticsScope = "" | `source:${string}` | `account:${string}`;
export type WindowBucket = { startMs: number; endMs: number; label: string; fullLabel: string; showLabel: boolean };
export type Analytics = { totals: UsageTotals; buckets: UsageBucket[] };

export const HOUR_MS = 60 * 60 * 1_000;
export const DAY_MS = 24 * HOUR_MS;

export function chartWindows(range: Range, locale: string, now = new Date(), rolling = false): WindowBucket[] {
  const count = range === "today" ? 24 : range === "week" ? 7 : 30;
  const bucketMs = range === "today" ? HOUR_MS : DAY_MS;
  // Today is the rolling last 24 hours through the current hour, not the
  // calendar day that starts at midnight. Week and month stay day-sized.
  const startMs = rolling ? now.getTime() - count * bucketMs : range === "today"
    ? new Date(now.getFullYear(), now.getMonth(), now.getDate(), now.getHours()).getTime() - (count - 1) * HOUR_MS
    : new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime() - (count - 1) * DAY_MS;
  const hour = new Intl.DateTimeFormat(locale, { hour: "2-digit", hourCycle: "h23" });
  const weekday = new Intl.DateTimeFormat(locale, { weekday: "short" });
  const day = new Intl.DateTimeFormat(locale, { day: "numeric" });
  const full = new Intl.DateTimeFormat(locale, rolling || range === "today"
    ? { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit", hourCycle: "h23" }
    : { day: "numeric", month: "long" });
  return Array.from({ length: count }, (_, index) => {
    const bucketStart = startMs + index * bucketMs;
    const date = new Date(bucketStart);
    return {
      startMs: bucketStart,
      endMs: bucketStart + bucketMs - 1,
      label: range === "today" ? hour.format(date) : range === "week" ? weekday.format(date) : day.format(date),
      fullLabel: full.format(date),
      showLabel: range === "week" || index % (range === "today" ? 4 : 5) === 0 || index === count - 1,
    };
  });
}

export function isOverviewAnalytics(value: unknown): value is Analytics {
  if (!value || typeof value !== "object") return false;
  const { totals, buckets } = value as Partial<Analytics>;
  return isUsageTotals(totals) && Array.isArray(buckets)
    && buckets.every((bucket) => bucket != null && Number.isFinite(bucket.startMs) && isUsageTotals(bucket.totals));
}

export function analyticsFromReport(page: LocalUsagePage): Analytics | null {
  if (page?.hasMore !== undefined || !isOverviewAnalytics(page)) return null;
  return { totals: page.totals, buckets: page.buckets };
}

export function fillBuckets(windows: WindowBucket[], buckets: UsageBucket[]) {
  const byStart = new Map(buckets.map((bucket) => [bucket.startMs, bucket.totals]));
  return windows.map((window) => byStart.get(window.startMs) ?? emptyUsageTotals());
}

export function lineSegments(points: Array<number | null>, max: number, connectGaps = false) {
  const segments: string[] = [];
  let pathSegment = "";
  points.forEach((pointValue, index) => {
    if (pointValue == null) {
      if (!connectGaps && pathSegment) {
        segments.push(pathSegment);
        pathSegment = "";
      }
      return;
    }
    const xPercent = (index + 0.5) / points.length * 100;
    const yPercent = (1 - pointValue / max) * 100;
    pathSegment += `${pathSegment ? " L" : "M"}${xPercent.toFixed(2)} ${yPercent.toFixed(2)}`;
  });
  if (pathSegment) segments.push(pathSegment);
  return segments;
}
