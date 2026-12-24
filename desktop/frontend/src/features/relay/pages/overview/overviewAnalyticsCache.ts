import { isOverviewAnalytics, type Analytics } from "./overviewAnalyticsModel";
import { createAnalyticsPersistence } from "./analyticsPersistence";

const MAX_CACHED_ANALYTICS = 8;
const ANALYTICS_REVALIDATION_COOLDOWN_MS = 1_000;
const ANALYTICS_STORAGE_KEY = "relay.overviewAnalyticsCache.v1";
type AnalyticsCacheEntry = { analytics: Analytics; updatedAt: number; revision: number };
type AnalyticsRead = { scope: string; generation: number; revision: number; promise: Promise<Analytics | null> };
const analyticsCache = new Map<string, AnalyticsCacheEntry>();
let analyticsInFlight: AnalyticsRead | undefined;
let cacheHydrated = false;
let cacheGeneration = 0;
const persistence = createAnalyticsPersistence(persistCache, (work) => {
  const timer = globalThis.setTimeout(work, 250);
  return () => globalThis.clearTimeout(timer);
});

if (typeof window !== "undefined") {
  window.addEventListener("pagehide", persistence.flush);
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState !== "visible") persistence.flush();
  });
}

function hydrateCache() {
  if (cacheHydrated) return;
  cacheHydrated = true;
  try {
    const stored = localStorage.getItem(ANALYTICS_STORAGE_KEY);
    if (!stored) return;
    const storedEntries: unknown = JSON.parse(stored);
    if (!Array.isArray(storedEntries)) return;
    storedEntries.slice(-MAX_CACHED_ANALYTICS).forEach((storedEntry) => {
      if (!storedEntry || typeof storedEntry !== "object") return;
      const storedEntryRecord = storedEntry as { scope?: unknown; value?: unknown };
      const { scope, value } = storedEntryRecord;
      if (typeof scope !== "string" || !isOverviewAnalytics(value)) return;
      // Display persisted snapshots immediately and revalidate after each restart.
      analyticsCache.set(scope, { analytics: value, updatedAt: 0, revision: -1 });
    });
  } catch {
    // A corrupt or unavailable browser store must not block the Overview.
  }
}

function persistCache() {
  try {
    localStorage.setItem(ANALYTICS_STORAGE_KEY, JSON.stringify(
      Array.from(analyticsCache, ([scope, cachedScope]) => ({
        scope,
        value: cachedScope.analytics,
      })),
    ));
  } catch {
    // Storage quota and privacy-mode failures are non-fatal for analytics.
  }
}

export function getCachedOverviewAnalytics(scope: string) {
  hydrateCache();
  return analyticsCache.get(scope)?.analytics ?? null;
}

export function rememberOverviewAnalytics(scope: string, analytics: Analytics, revision = 0) {
  hydrateCache();
  analyticsCache.delete(scope);
  analyticsCache.set(scope, { analytics, updatedAt: Date.now(), revision });
  while (analyticsCache.size > MAX_CACHED_ANALYTICS) {
    const oldestScope = analyticsCache.keys().next().value;
    if (oldestScope === undefined) break;
    analyticsCache.delete(oldestScope);
  }
  // Publish the in-memory report now; serialize only the latest bounded
  // cache later, or flush it when the document is hidden/closed.
  persistence.request();
}

export function clearOverviewAnalytics() {
  cacheGeneration += 1;
  cacheHydrated = true;
  analyticsCache.clear();
  persistence.request();
  persistence.flush();
}

export function isOverviewAnalyticsFresh(scope: string, revision = 0, now = Date.now()) {
  hydrateCache();
  const cacheEntry = analyticsCache.get(scope);
  if (cacheEntry?.revision !== revision) return false;
  const age = now - cacheEntry.updatedAt;
  return age >= 0 && age < ANALYTICS_REVALIDATION_COOLDOWN_MS;
}

/** Shares one native read and skips scopes abandoned while it is running. */
export function loadOverviewAnalytics(scope: string, loader: () => Promise<Analytics | null>, revision = 0, signal?: AbortSignal): Promise<Analytics | null> {
  return readAnalytics(scope, loader, revision, cacheGeneration, signal);
}

function readAnalytics(scope: string, loader: () => Promise<Analytics | null>, revision: number, generation: number, signal?: AbortSignal): Promise<Analytics | null> {
  if (signal?.aborted) return Promise.reject(signal.reason);
  if (generation !== cacheGeneration) return Promise.resolve(null);
  const existing = analyticsInFlight;
  if (existing) {
    if (existing.revision === revision && existing.scope === scope && existing.generation === generation) return existing.promise;
    // SQLite serializes reports; wait here rather than queue an uncancellable
    // native call for a scope the user may already have abandoned.
    const reload = () => readAnalytics(scope, loader, revision, generation, signal);
    return existing.promise.then(reload, reload);
  }
  const analyticsRequest = loader()
    .then((loadedAnalytics) => {
      if (generation !== cacheGeneration) return null;
      if (loadedAnalytics) rememberOverviewAnalytics(scope, loadedAnalytics, revision);
      return loadedAnalytics;
    })
    .finally(() => {
      if (analyticsInFlight?.promise === analyticsRequest) analyticsInFlight = undefined;
    });
  analyticsInFlight = { scope, generation, revision, promise: analyticsRequest };
  return analyticsRequest;
}
