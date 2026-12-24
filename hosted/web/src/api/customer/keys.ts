import { isHostedModelId } from "@shared/hosted/hostedModels";
import { control, isUnixSeconds as timestamp, isUuid as uuid, record } from "../control";
import { readOperationCursorPage, type OperationPageFilter } from "../cursorPage";
import { isNonnegativeI64, parseUnsignedDecimal } from "../wireDecimal";

export const maxKeyModels = 128;

export type KeyStatus = "active" | "paused" | "revoked" | "expired";

export interface KeyBudget {
  monthly_limit_micro_usd: string | null;
  month_utc: string;
  month_charged_micro_usd: string;
  month_reserved_micro_usd: string;
  budget_revision: string;
}

export interface OwnKey {
  id: string; name: string; prefix: string; status: KeyStatus;
  operation_id: string; replaces_key_id: string | null; expires_at_s: number; last_request_at_s: number | null;
  allowed_models: string[] | null; model_policy_revision: string;
  budget?: KeyBudget;
}
function budget(v: Record<string, unknown>): KeyBudget | undefined {
  const { monthly_limit_micro_usd: limit, month_utc: month, month_charged_micro_usd: charged,
    month_reserved_micro_usd: reserved, budget_revision: revision } = v;
  if ([limit, month, charged, reserved, revision].every(field => field === undefined)) return;
  if ((limit !== null && (!isNonnegativeI64(limit) || limit === "0")) || !isNonnegativeI64(revision)
    || typeof month !== "string" || !/^\d{4}-(0[1-9]|1[0-2])$/.test(month)
    || typeof charged !== "string" || parseUnsignedDecimal(charged, 40) === null
    || typeof reserved !== "string" || parseUnsignedDecimal(reserved, 40) === null) throw new Error("Invalid key budget");
  return { monthly_limit_micro_usd: limit, month_utc: month, month_charged_micro_usd: charged,
    month_reserved_micro_usd: reserved, budget_revision: revision };
}
function modelIds(raw: unknown, min: number, max: number): raw is string[] {
  return Array.isArray(raw) && raw.length >= min && raw.length <= max &&
    raw.every(isHostedModelId) && new Set(raw).size === raw.length;
}
function masked(v: unknown): OwnKey {
  if (!record(v) || !uuid(v.id) || !uuid(v.operation_id) || !("replaces_key_id" in v)
    || (v.replaces_key_id !== null && !uuid(v.replaces_key_id)) || typeof v.name !== "string"
    || !v.name.trim() || [...v.name].length > 80 || v.prefix !== "rlk_" + v.id.replaceAll("-", "").slice(0,12)
    || (v.status !== "active" && v.status !== "paused" && v.status !== "revoked" && v.status !== "expired")
    || !timestamp(v.expires_at_s) || (v.last_request_at_s !== null && !timestamp(v.last_request_at_s))
    || (v.allowed_models !== null && !modelIds(v.allowed_models, 1, maxKeyModels))
    || !isNonnegativeI64(v.model_policy_revision)
    || "secret" in v || "verifier" in v) throw new Error("Invalid masked key");
  const spending = budget(v);
  return { id:v.id, name:v.name, prefix:v.prefix as string, status:v.status, operation_id:v.operation_id,
    ...(spending && { budget: spending }),
    replaces_key_id:v.replaces_key_id, expires_at_s:v.expires_at_s, last_request_at_s:v.last_request_at_s,
    allowed_models: v.allowed_models, model_policy_revision: v.model_policy_revision };
}
export async function readKeys(filter?: OperationPageFilter, signal?: AbortSignal) {
  const { items: keys, next } = await readOperationCursorPage("key", filter, signal, masked, item => item.operation_id);
  return { keys, next };
}
export async function readKeyModels(signal?: AbortSignal) {
  const v = await control("keys/models", signal ? { signal } : undefined);
  if (!modelIds(v.items, 0, 4096)) throw new Error("Invalid model choices");
  return v.items;
}
const sameModels = (a: string[] | null, b: string[] | null) =>
  a === b || a !== null && b !== null && a.length === b.length && a.every(model => b.includes(model));

export async function issueKey(csrf: string, op: string, name: string, original: OwnKey | null,
  expires: string | null = null, models: string[] | null = null, limit: string | null = null) {
  // A calendar day ends in the user's zone, including across daylight-saving transitions.
  const expiresAt = expires === null ? null : Date.parse(`${expires}T23:59:59`) / 1000;
  if (expiresAt !== null && !timestamp(expiresAt)) throw new Error("Invalid key expiry");
  const v = await control("keys", { method: "POST", headers: { "Content-Type":"application/json", "X-Relay-CSRF":csrf },
    body: JSON.stringify({ operation_id:op, name, replaces_key_id:original?.id ?? null, expires_at_s:expiresAt,
      ...(original && { expected_operation_id: original.operation_id }),
      ...(models && { allowed_models: models }), ...(limit && { monthly_limit_micro_usd: limit }) }) });
  const key = masked(v.key);
  if (key.operation_id !== op || key.name !== name || (original ? key.id !== original.id : key.replaces_key_id !== null)
    || (expiresAt !== null && key.expires_at_s !== expiresAt)) throw new Error("Unexpected key record");
  if (v.secret === undefined) return { key, secret:null };
  if (typeof v.secret !== "string" || !/^rlk_[a-f0-9]{32}\.[a-f0-9]{64}$/.test(v.secret)
    || !v.secret.startsWith(`rlk_${key.id.replaceAll("-", "")}.`)
    || (original === null && (!sameModels(key.allowed_models, models) || (key.budget?.monthly_limit_micro_usd ?? null) !== limit))) {
    throw new Error("Invalid new credential");
  }
  return { key, secret:v.secret };
}
export async function saveKeyBudget(csrf: string, current: OwnKey, monthly_limit_micro_usd: string | null) {
  if (!current.budget) throw new Error("Missing key budget");
  const v = await control(`keys/${encodeURIComponent(current.id)}/budget`, {
    method: "PUT", headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf },
    body: JSON.stringify({ expected_revision: current.budget.budget_revision, monthly_limit_micro_usd }),
  });
  const key = masked(v.key);
  if (key.id !== current.id || key.budget?.monthly_limit_micro_usd !== monthly_limit_micro_usd || "secret" in v) {
    throw new Error("Key budget not confirmed");
  }
  return key;
}
export async function saveKeyModels(csrf: string, current: OwnKey, allowed_models: string[] | null) {
  const v = await control(`keys/${encodeURIComponent(current.id)}/models`, {
    method: "PUT", headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf },
    body: JSON.stringify({ expected_revision: current.model_policy_revision, allowed_models }),
  });
  const key = masked(v.key);
  if (key.id !== current.id || !sameModels(key.allowed_models, allowed_models) || "secret" in v) {
    throw new Error("Key model policy not confirmed");
  }
  return key;
}
export async function setKeyPaused(csrf: string, id: string, paused: boolean) {
  const v = await control("keys/" + encodeURIComponent(id), { method: "PATCH",
    headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf }, body: JSON.stringify({ paused }) });
  const key = masked(v.key);
  if (key.id !== id || key.status !== (paused ? "paused" : "active")) throw new Error("Key state not confirmed");
  return key;
}
export async function revokeKey(csrf: string, id: string) {
  const v = await control("keys/" + encodeURIComponent(id), { method:"DELETE", headers:{"X-Relay-CSRF":csrf} });
  if (v.id !== id || v.revoked !== true) throw new Error("Revocation not confirmed");
}
