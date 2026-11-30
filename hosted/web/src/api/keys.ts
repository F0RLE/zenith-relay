import { control, isUnixSeconds as timestamp, isUuid as uuid, record } from "./control";
import { readOperationCursorPage, type OperationPageFilter } from "./cursorPage";

export type KeyStatus = "active" | "paused" | "revoked" | "expired";

export interface OwnKey {
  id: string; name: string; prefix: string; status: KeyStatus;
  operation_id: string; replaces_key_id: string | null; expires_at_s: number; last_request_at_s: number | null;
}
function masked(v: unknown): OwnKey {
  if (!record(v) || !uuid(v.id) || !uuid(v.operation_id) || !("replaces_key_id" in v)
    || (v.replaces_key_id !== null && !uuid(v.replaces_key_id)) || typeof v.name !== "string"
    || !v.name.trim() || [...v.name].length > 80 || v.prefix !== "rlk_" + v.id.replaceAll("-", "").slice(0,12)
    || (v.status !== "active" && v.status !== "paused" && v.status !== "revoked" && v.status !== "expired")
    || !timestamp(v.expires_at_s) || (v.last_request_at_s !== null && !timestamp(v.last_request_at_s))
    || "secret" in v || "verifier" in v) throw new Error("Invalid masked key");
  return { id:v.id, name:v.name, prefix:v.prefix as string, status:v.status, operation_id:v.operation_id,
    replaces_key_id:v.replaces_key_id, expires_at_s:v.expires_at_s, last_request_at_s:v.last_request_at_s };
}
export async function readKeys(filter?: OperationPageFilter, signal?: AbortSignal) {
  const { items: keys, next } = await readOperationCursorPage("key", filter, signal, masked, item => item.operation_id);
  return { keys, next };
}
export async function issueKey(csrf: string, op: string, name: string, original: string | null) {
  const v = await control("keys", { method: "POST", headers: { "Content-Type":"application/json", "X-Relay-CSRF":csrf },
    body: JSON.stringify({ operation_id:op, name, replaces_key_id:original }) });
  const key = masked(v.key);
  if (key.operation_id !== op || key.name !== name || key.replaces_key_id !== original) throw new Error("Unexpected key record");
  if (v.secret === undefined) return { key, secret:null };
  if (typeof v.secret !== "string" || !/^rlk_[a-f0-9]{32}\.[a-f0-9]{64}$/.test(v.secret)
    || !v.secret.startsWith(`rlk_${key.id.replaceAll("-", "")}.`)) throw new Error("Invalid new credential");
  return { key, secret:v.secret };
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
