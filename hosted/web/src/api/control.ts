export const uuidText = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;
export const csrfText = /^[0-9a-f]{64}$/;
export const isUuid = (v: unknown): v is string => typeof v === "string" && uuidText.test(v);
export const record = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

const lastUnixSecond = 253_402_300_799;
const isUnixTimestamp = (value: unknown, max: number): value is number =>
  typeof value === "number" && Number.isSafeInteger(value) && value > 0 && value <= max;

export const isUnixSeconds = (value: unknown): value is number => isUnixTimestamp(value, lastUnixSecond);
export const isUnixMillis = (value: unknown): value is number => isUnixTimestamp(value, lastUnixSecond * 1000 + 999);

export class ControlError extends Error {
  constructor(readonly status: number, readonly code?: string, readonly details?: Record<string, unknown>) {
    super("Control request failed");
  }
}

export function createControlReadGate(reload: () => void) {
  let version = 0, writing = false, reloadPending = false;
  return {
    get readVersion() { return writing ? undefined : version; },
    get writing() { return writing; },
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
export function observeControl<T>(read: () => Promise<T>, updated: (v: T) => void, failed: (e: unknown) => void,
  { pollMs, gate }: { pollMs?: number | undefined; gate?: { readonly readVersion: number | undefined } } = {}) {
  let mounted = true, running = false;
  const refresh = async () => {
    if (!mounted || running) return;
    const version = gate?.readVersion;
    if (gate && version === undefined) return;
    const current = () => mounted && version === gate?.readVersion;
    running = true;
    try { const v = await read(); if (current()) updated(v); }
    catch (e) { if (current()) failed(e); }
    finally { running = false; }
  };
  const returned = () => { if (!document.hidden) void refresh(); };
  void refresh();
  const timer = pollMs === undefined ? undefined : window.setInterval(returned, pollMs);
  window.addEventListener("focus", returned);
  document.addEventListener("visibilitychange", returned);
  return () => {
    mounted = false;
    window.clearInterval(timer);
    window.removeEventListener("focus", returned);
    document.removeEventListener("visibilitychange", returned);
  };
}

export async function controlResponse(path: string, init: RequestInit = {}) {
  if (path.length > 8192
    || !/^[a-z][a-z0-9_-]*(?:\/[a-z0-9_-]+)*(?:\?[a-zA-Z0-9_~.*%=&+:-]*)?$/.test(path)) throw new Error("Invalid control path");
  const r = await fetch("/api/hosted/v1/" + path, {
    ...init,
    mode: "same-origin", credentials: init.credentials === "omit" ? "omit" : "same-origin", redirect: "error", cache: "no-store",
    signal: init.signal ? AbortSignal.any([init.signal, AbortSignal.timeout(12000)]) : AbortSignal.timeout(12000),
  });
  if (!r.ok) {
    const body: unknown = await r.json().catch(() => null);
    const error = record(body) && record(body.error) ? body.error : undefined;
    const code = error?.code;
    throw new ControlError(r.status, typeof code === "string" && /^[a-z_]{1,48}$/.test(code) ? code : undefined,
      record(error?.details) ? error.details : undefined);
  }
  return r;
}

export async function control(path: string, init: RequestInit = {}) {
  const r = await controlResponse(path, init);
  if (r.headers.get("content-type")?.split(";")[0] !== "application/json") throw new Error("Invalid control response");
  const v: unknown = await r.json();
  if (!record(v) || !record(v.meta) || v.meta.api_version !== "1"
    || !isUuid(v.meta.request_id) || !record(v.data)) throw new Error("Invalid control envelope");
  return v.data;
}

export async function applyOwnerCommand<T extends { operation_id: string }>(path: string, csrf: string, command: T) {
  const result = await control(path, {
    method: "POST", headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf },
    body: JSON.stringify(command),
  });
  if (result.applied !== true || result.operation_id !== command.operation_id) throw new Error("Operation not acknowledged");
}
