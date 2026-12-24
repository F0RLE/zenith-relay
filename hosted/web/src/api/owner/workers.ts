import { control, isNonNilUuid, record } from "../control";
import { confirmWithOwner } from "./ownerSession";

const path = "admin/operations/workers";
const fingerprint = (v: unknown): v is string | null => v === null || typeof v === "string" && /^[0-9a-f]{64}$/.test(v);
const count = (v: unknown, max = Number.MAX_SAFE_INTEGER): v is number =>
  typeof v === "number" && Number.isSafeInteger(v) && v >= 0 && v <= max;
const invalid = (): never => { throw new Error("Invalid worker response"); };
const version = (v: unknown): v is string => typeof v === "string" && /^\d{1,5}\.\d{1,5}\.\d{1,5}$/.test(v);
const optional = (v: unknown, max?: number) => v == null ? null : count(v, max) ? v : invalid();

function hostStats(v: unknown) {
  if (!record(v)) return invalid();
  return { cores: optional(v.cores), cpu: optional(v.cpu, 100), memory: optional(v.memory, 100),
    ram_mib: optional(v.ram_mib), uptime_s: optional(v.uptime_s), rx_bps: optional(v.rx_bps), tx_bps: optional(v.tx_bps) };
}

function workerStats(s: unknown) {
  if (s === null) return null;
  if (!record(s) || !count(s.active, 32) || !count(s.streams, s.active) || !count(s.network_bps)
    || !count(s.capacity, 32) || !count(s.completed) || !count(s.failed) || !count(s.latency_ms)
    || (s.version != null && !version(s.version)) || s.max_slots === 0) return invalid();
  return { ...hostStats(s), version: s.version ?? null, max_slots: optional(s.max_slots, 32),
    active: s.active, streams: s.streams, capacity: s.capacity, network_bps: s.network_bps,
    latency_ms: s.latency_ms, completed: s.completed, failed: s.failed };
}

function parseWorker(v: unknown) {
  if (!record(v) || !isNonNilUuid(v.id) || typeof v.revision !== "string" || !/^[1-9]\d{0,18}$/.test(v.revision)
    || typeof v.label !== "string" || !v.label || v.label.length > 96 || !count(v.slots, 32) || !v.slots
    || typeof v.automatic !== "boolean" || (v.automatic && v.slots !== 32)
    || typeof v.pending !== "boolean" || typeof v.enabled !== "boolean" || typeof v.online !== "boolean"
    || typeof v.updating !== "boolean" || !fingerprint(v.build)) return invalid();
  return { id: v.id, revision: v.revision, label: v.label, slots: v.slots, automatic: v.automatic, pending: v.pending,
    online: v.online, enabled: v.enabled, updating: v.updating, build: v.build,
    stats: v.online ? workerStats(v.stats) : null };
}

export type HostStats = ReturnType<typeof hostStats>;
export type WorkerNode = ReturnType<typeof parseWorker>;
function executorLoad(load: unknown) {
  if (load == null) return null;
  if (!record(load) || !count(load.active, 16384) || !count(load.capacity, 16384)
    || !count(load.waiting, 1024)) return invalid();
  return { active: load.active, capacity: load.capacity, waiting: load.waiting, storage: optional(load.storage_mib) };
}
export type ExecutorLoad = ReturnType<typeof executorLoad>;
export async function readWorkers(signal: AbortSignal) {
  const data = await control(path, { signal });
  if (!record(data.primary) || !version(data.primary.version) || !Array.isArray(data.workers)
    || data.workers.length > 32 || typeof data.secure !== "boolean" || !fingerprint(data.build))
    return invalid();
  const primary = { version: data.primary.version, load: executorLoad(data.primary.load),
    host: data.primary.host === null ? null : hostStats(data.primary.host) };
  return { primary, rows: data.workers.map(parseWorker), secure: data.secure, build: data.build };
}

export type Change = { action: "add"; label: string }
  | { action: "rename"; node: WorkerNode; label: string }
  | { action: "pause" | "resume" | "remove" | "update" | "auto"; node: WorkerNode }
  | { action: "resize"; node: WorkerNode; slots: number };

export function changeWorker(csrf: string, change: Change) {
  const operation_id = crypto.randomUUID();
  const target = change.action === "add"
    ? { id: crypto.randomUUID(), revision: "0" }
    : { id: change.node.id, revision: change.node.revision };
  return confirmWithOwner(path, csrf, {
    operation_id, action: change.action, ...target, ...("label" in change && { label: change.label }),
    ...("slots" in change && { slots: change.slots }),
  }, path, data => {
    if (data.applied !== true || data.operation_id !== operation_id) return;
    if (change.action !== "add") return { command: "", id: target.id };
    if (typeof data.command === "string" && data.command.length <= 4096) return { command: data.command, id: target.id };
  });
}
