import { desktopAppearance } from "../components/desktopAppearance";
import { approveRequest, invalidateDesktopAccess } from "./desktopAuthorization";

const uuidText = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;
export const csrfText = /^[0-9a-f]{64}$/;
export const isUuid = (v: unknown): v is string => typeof v === "string" && uuidText.test(v);
export const isNonNilUuid = (v: unknown): v is string => isUuid(v) && v !== "00000000-0000-0000-0000-000000000000";
export const record = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

const lastUnixSecond = 253_402_300_799;
const isUnixTimestamp = (value: unknown, max: number): value is number =>
  typeof value === "number" && Number.isSafeInteger(value) && value > 0 && value <= max;

export const isUnixSeconds = (value: unknown): value is number => isUnixTimestamp(value, lastUnixSecond);
export const isUnixMillis = (value: unknown): value is number => isUnixTimestamp(value, lastUnixSecond * 1000 + 999);

export class ControlError extends Error {
  constructor(readonly status: number, readonly code?: string, readonly details?: Record<string, unknown>,
    readonly requestId?: string, readonly retryAfterSeconds?: number, readonly retryable = false) {
    super("Control request failed");
  }
}

export class InvalidControlResponse extends Error {}
export class ControlTransportError extends TypeError {}

// Only carry the structured fields used by the invoice and proxy forms.
function formDetails(code: string | undefined, value: unknown) {
  if (!record(value)) return;
  if (code === "open_invoice_limit" && Number.isSafeInteger(value.open_count) && Number.isSafeInteger(value.open_limit))
    return { open_count: value.open_count, open_limit: value.open_limit };
  if (code === "invalid_proxy_list" && Array.isArray(value.lines)
    && value.lines.every(n => Number.isSafeInteger(n) && n > 0)) return { lines: value.lines };
}

// A temporary read failure can leave the last successful snapshot on screen.
export function shouldDiscardReadSnapshot(error: unknown) {
  return error instanceof ControlError && error.status < 500 && error.status !== 429;
}

/** Read once; cleanup cancels the request and discards either late outcome. */
export function readControlOnce<T>(
  read: (signal: AbortSignal) => Promise<T>,
  updated: (value: T) => void,
  failed?: (error: unknown) => void,
  { timeoutMs }: { timeoutMs?: number } = {},
): () => void {
  const request = new AbortController();
  const signal = timeoutMs === undefined ? request.signal
    : AbortSignal.any([request.signal, AbortSignal.timeout(timeoutMs)]);

  void (async () => {
    try {
      const value = await read(signal);
      if (request.signal.aborted) return;
      signal.throwIfAborted();
      updated(value);
    } catch (error) {
      if (!request.signal.aborted) failed?.(error);
    }
  })();
  return () => request.abort();
}

export function createControlReadGate(reload: () => void) {
  let version = 0, writing = false, reloadPending = false;
  return {
    get readVersion() { return writing ? undefined : version; },
    refresh() {
      version++;
      if (writing) reloadPending = true;
      else reload();
    },
    startWrite() {
      if (writing) return false;
      writing = true;
      version++;
      return true;
    },
    finishWrite() {
      writing = false;
      if (reloadPending) {
        reloadPending = false;
        reload();
      }
    },
  };
}

// Pass an interval only for reads that do not extend the idle session.
export const catalogPollMs = 60_000;
export const inventoryPollMs = 10_000;
const resumePairMs = 400;

export function observeControl<T>(read: (signal: AbortSignal) => Promise<T>, updated: (v: T) => void, failed: (e: unknown) => void,
  { pollMs, pollWhen, gate, onResume }: {
    pollMs?: number | undefined; pollWhen?: () => boolean; gate?: { readonly readVersion: number | undefined };
    onResume?: () => void;
  } = {}) {
  let request = new AbortController();
  let running = false;
  let retryAt = 0;
  let timer: number | undefined;
  let lastResume: { at: number; type: string; version: number | undefined } | undefined;
  const pause = () => {
    window.clearInterval(timer);
    timer = undefined;
  };
  const poll = () => {
    if (pollMs === undefined || document.hidden || timer !== undefined) return;
    timer = window.setInterval(() => {
      if (!document.hidden && Date.now() >= retryAt && (!pollWhen || pollWhen())) void refresh();
    }, pollMs);
  };
  const refresh = async (resume = false) => {
    const { signal } = request;
    if (signal.aborted || running) return;
    const version = gate?.readVersion;
    if (gate && version === undefined) return;
    const current = () => !signal.aborted && version === gate?.readVersion;
    running = true;
    if (resume) onResume?.();
    try { const v = await read(signal); if (current()) updated(v); }
    catch (e) {
      if (!current()) return;
      if (e instanceof ControlError && e.retryAfterSeconds) retryAt = Date.now() + e.retryAfterSeconds * 1000;
      failed(e);
    }
    finally { if (!signal.aborted) running = false; }
  };
  const blur = () => { lastResume = undefined; };
  const returned = (event: Event) => {
    if (document.hidden) {
      blur();
      pause();
      return;
    }
    const at = Date.now();
    if (at < retryAt || running || (gate && gate.readVersion === undefined)) {
      poll();
      return;
    }
    // Restoring one window can emit both visibilitychange and focus, in either
    // order, even after a fast read has finished. A real blur starts a new visit.
    if (pollMs !== undefined && !onResume && lastResume && gate?.readVersion === lastResume.version
      && lastResume.type !== event.type && at >= lastResume.at && at - lastResume.at < resumePairMs) {
      lastResume.type = "paired";
      return;
    }
    lastResume = { at, type: event.type, version: gate?.readVersion };
    pause();
    poll();
    void refresh(true);
  };
  const online = () => {
    // A reply from before the outage must not win over the reconnect read.
    if (running) {
      request.abort();
      request = new AbortController();
      running = false;
    }
    blur();
    if (!document.hidden && Date.now() >= retryAt) void refresh(true);
  };
  void refresh();
  poll();
  window.addEventListener("focus", returned);
  window.addEventListener("blur", blur);
  if (pollMs !== undefined) window.addEventListener("online", online);
  document.addEventListener("visibilitychange", returned);
  return () => {
    request.abort();
    pause();
    window.removeEventListener("focus", returned);
    window.removeEventListener("blur", blur);
    window.removeEventListener("online", online);
    document.removeEventListener("visibilitychange", returned);
  };
}

let pendingWrites = 0;
export const hasPendingControlWrites = () => pendingWrites > 0;

export async function controlResponse(path: string, init: RequestInit = {}, timeoutMs = 12000) {
  if (path.length > 8192
    || !/^[a-z][a-z0-9_-]*(?:\/[a-z0-9_-]+)*(?:\?[a-zA-Z0-9_~.*%=&+:-]*)?$/.test(path)) throw new Error("Invalid control path");
  const headers = new Headers(init.headers);
  init = await approveRequest(path, init, headers, (intent, csrf) => control("admin/desktop-auth/challenge", {
    method: "POST", headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf }, body: JSON.stringify(intent),
    signal: init.signal ?? null,
  }));
  if (desktopAppearance?.integrated === true) headers.set("X-Relay-Client", "desktop");
  const writing = import.meta.env.MODE !== "production" && desktopAppearance?.integrated && init.method && init.method !== "GET";
  if (writing) pendingWrites++;
  let r: Response;
  try {
    r = await fetch("/api/hosted/v1/" + path, {
      ...init, headers,
      mode: "same-origin", credentials: init.credentials === "omit" ? "omit" : "same-origin", redirect: "error", cache: "no-store",
      signal: init.signal ? AbortSignal.any([init.signal, AbortSignal.timeout(timeoutMs)]) : AbortSignal.timeout(timeoutMs),
    });
  } catch (error) {
    // Only fetch failures are evidence of a transport problem, not parser TypeErrors.
    if (error instanceof TypeError) throw new ControlTransportError("Control request interrupted");
    throw error;
  } finally {
    if (writing) pendingWrites--;
  }
  if (!r.ok) {
    const body: unknown = await r.json().catch(() => null);
    const error = record(body) && record(body.error) ? body.error : undefined;
    const code = typeof error?.code === "string" && /^[a-z][a-z0-9_]{0,63}$/.test(error.code)
      && !Object.hasOwn(Object.prototype, error.code) ? error.code : undefined;
    const wait = r.headers.get("retry-after");
    if (code === "trusted_desktop_required" || (r.status === 401 && path.startsWith("admin/"))) {
      invalidateDesktopAccess();
    }
    throw new ControlError(r.status, code, formDetails(code, error?.details),
      isNonNilUuid(error?.request_id) ? error.request_id : undefined,
      wait && /^\d{1,9}$/.test(wait) ? Number(wait) : undefined,
      error?.retryable === true && (!init.method || init.method === "GET" || init.method === "HEAD"));
  }
  return r;
}

export async function control(path: string, init: RequestInit = {}, timeoutMs?: number) {
  const r = await controlResponse(path, init, timeoutMs);
  if (r.headers.get("content-type")?.split(";")[0]?.trim().toLowerCase() !== "application/json")
    throw new InvalidControlResponse("Invalid control response");
  const v: unknown = await r.json().catch(error => {
    if (error instanceof SyntaxError) throw new InvalidControlResponse("Invalid control JSON");
    if (error instanceof TypeError) throw new ControlTransportError("Control response interrupted");
    throw error;
  });
  if (!record(v) || !record(v.meta) || v.meta.api_version !== "1"
    || !isUuid(v.meta.request_id) || !record(v.data)) throw new InvalidControlResponse("Invalid control envelope");
  return v.data;
}
