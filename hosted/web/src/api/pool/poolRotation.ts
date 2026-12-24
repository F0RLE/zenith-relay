import { isPoolMemberControlValue, rotationPressures, type PoolRoutingMember, type PoolRoutingPolicy, type RotationLoad } from "@shared/pool/poolRotation";
import { control, isNonNilUuid, record } from "../control";
import { postOwnerOperation } from "../owner/ownerSession";
import { poolMemberStatuses, type PoolMemberStatus } from "@shared/pool/poolStatus";

export type PoolMode = "automatic" | "round_robin" | "failover";
export const apiConcurrencyMax = 32;
type Limits = { max_concurrency: number; requests_per_minute: number };
type RotationMember = { source_id: string; label: string; paused: boolean; limits?: Limits; load?: RotationLoad };
export type PoolRotation = {
  scope_id: string; revision: string; mode: PoolMode; members: RotationMember[];
  executor?: { active: number; capacity: number; waiting: number };
};
export type PoolRotationChange = {
  operation_id: string; scope_id: string; expected_revision: string; mode: PoolMode; member_order: string[];
  limits?: (Limits & { source_id: string })[];
};
export type AccountPoolRotation = {
  revision: string; policy: PoolRoutingPolicy; members: { id: string; label: string; status: PoolMemberStatus; load?: RotationLoad }[];
  rpm_supported?: boolean;
};

const path = "admin/pools/rotation";
const accountsPath = "admin/local-accounts/rotation";
const invalid = (): never => { throw new Error("Invalid pool rotation"); };
const revisionDigest = (v: unknown): v is string => typeof v === "string" && /^[a-f0-9]{64}$/.test(v) && v.length === 64;
const count = (v: unknown): v is number => typeof v === "number" && Number.isSafeInteger(v) && v >= 0;

function rotationLoad({ active, slots, pressure }: Record<string, unknown>): { load?: RotationLoad } {
  if (active === undefined && slots === undefined && pressure === undefined) return {};
  const reason = rotationPressures.find(id => id === pressure);
  if (!count(active) || !count(slots) || (pressure != null && !reason)) return invalid();
  return { load: { active, slots, ...(reason && { pressure: reason }) } };
}

function sourceLimits({ max_concurrency, requests_per_minute }: Record<string, unknown>): { limits?: Limits } {
  if (max_concurrency === undefined && requests_per_minute === undefined) return {};
  if (!isPoolMemberControlValue("maxConcurrency", max_concurrency) || max_concurrency > apiConcurrencyMax
    || !isPoolMemberControlValue("requestsPerMinute", requests_per_minute)) return invalid();
  return { limits: { max_concurrency, requests_per_minute } };
}

export function isPoolMode(value: unknown): value is PoolMode {
  return value === "automatic" || isOrderedPoolMode(value);
}

export function isOrderedPoolMode(value: unknown): value is Exclude<PoolMode, "automatic"> {
  return value === "round_robin" || value === "failover";
}

export function parsePoolRotation(data: Record<string, unknown>): PoolRotation {
  const { scope_id, revision, mode, members } = data;
  if (!isNonNilUuid(scope_id) || !revisionDigest(revision)
    || !isPoolMode(mode) || !Array.isArray(members) || members.length > 128) return invalid();
  const seen = new Set<string>();
  let executor: PoolRotation["executor"];
  if (data.executor != null) {
    if (!record(data.executor)) return invalid();
    const { active, capacity, waiting } = data.executor;
    if (!count(active) || !count(capacity) || !count(waiting)) return invalid();
    executor = { active, capacity, waiting };
  }
  return { scope_id, revision, mode, ...(executor && { executor }), members: members.map((member: unknown) => {
    if (!record(member) || !isNonNilUuid(member.source_id) || seen.has(member.source_id)
      || typeof member.label !== "string" || !member.label.trim() || member.label.length > 96 || /\p{Cc}/u.test(member.label)
      || typeof member.paused !== "boolean") return invalid();
    seen.add(member.source_id);
    return { source_id: member.source_id, label: member.label, paused: member.paused, ...sourceLimits(member), ...rotationLoad(member) };
  }) };
}

export async function readPoolRotation(signal: AbortSignal) {
  return parsePoolRotation(await control(path, { signal }));
}

export function changePoolRotation(csrf: string, command: PoolRotationChange) {
  return postOwnerOperation(path, csrf, command);
}

export function parseAccountPoolRotation(data: Record<string, unknown>): AccountPoolRotation {
  const { revision, policy, members } = data;
  if (!revisionDigest(revision) || !record(policy) || policy.version !== 3
    || (policy.conservative !== undefined && typeof policy.conservative !== "boolean")
    || (data.rpm_supported !== undefined && typeof data.rpm_supported !== "boolean")
    || (!isPoolMode(policy.mode) && policy.mode !== "subscription_expiry" && policy.mode !== "weighted_round_robin")
    || !Array.isArray(members) || members.length > 1024
    || !Array.isArray(policy.members) || policy.members.length !== members.length) return invalid();
  const seen = new Set<string>();
  const roster = members.map((row: unknown) => {
    if (!record(row) || !isNonNilUuid(row.id) || seen.has(row.id)
      || typeof row.label !== "string" || !row.label.trim() || row.label.length > 160 || /\p{Cc}/u.test(row.label)) return invalid();
    const status = poolMemberStatuses.find(status => status === row.status);
    if (!status) return invalid();
    seen.add(row.id);
    return { id: row.id, label: row.label, status, ...rotationLoad(row) };
  });
  const configured = policy.members.map((row: unknown): PoolRoutingMember => {
    if (!record(row) || row.kind !== "account" || !isNonNilUuid(row.id) || !seen.delete(row.id)
      || !isPoolMemberControlValue("weight", row.weight) || !isPoolMemberControlValue("maxConcurrency", row.maxConcurrency)) return invalid();
    const { requestsPerMinute } = row;
    if (requestsPerMinute !== undefined && !isPoolMemberControlValue("requestsPerMinute", requestsPerMinute)) return invalid();
    return { kind: "account", id: row.id, weight: row.weight, maxConcurrency: row.maxConcurrency,
      ...(requestsPerMinute !== undefined && { requestsPerMinute }) };
  });
  return { revision, policy: { version: 3, mode: policy.mode, members: configured,
    ...(policy.conservative !== undefined && { conservative: policy.conservative }) }, members: roster,
    ...(data.rpm_supported !== undefined && { rpm_supported: data.rpm_supported }) };
}

export async function readAccountPoolRotation(signal: AbortSignal) {
  return parseAccountPoolRotation(await control(accountsPath, { signal }));
}

export async function changeAccountPoolRotation(csrf: string, revision: string, policy: PoolRoutingPolicy) {
  const data = await control(accountsPath, {
    method: "PUT", headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf },
    body: JSON.stringify({ expected_revision: revision, policy }),
  });
  if (!revisionDigest(data.revision)) throw new Error("Rotation not acknowledged");
  return data.revision;
}
