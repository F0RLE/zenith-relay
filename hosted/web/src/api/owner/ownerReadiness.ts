import { control, isUnixMillis as stamp, record } from "../control";
import { isServiceMode } from "./ownerSession";

type Status = "not_configured" | "pending" | "passed" | "expired";
const checkReasons = {
  database: { schema_matches: "passed" },
  owner: { owner_session_verified: "passed" },
  test_access: { identity_missing: "not_configured", test_access_needed: "pending",
    test_access_expired: "expired", test_access_approved: "passed" },
  public_entry: { public_https_missing: "not_configured", edge_unverified: "pending" },
  capacity: { offer_needed: "pending", test_offer_only: "pending" },
  payments: { merchant_needed: "pending", sandbox_only: "pending" },
  protection: { limits_unverified: "pending" },
  recovery: { restore_unverified: "pending" },
  funded_journey: { journey_unverified: "pending" },
} as const satisfies Record<string, Record<string, Status>>;
type CheckId = keyof typeof checkReasons;
type Reason = { [I in CheckId]: keyof typeof checkReasons[I] }[CheckId];
const checkIds = Object.keys(checkReasons) as CheckId[];
const fail = (): never => { throw new Error("Invalid readiness response"); };

export function parseReadiness(data: Record<string, unknown>) {
  const { mode, revision, schema_version, observed_at_ms, identity_configured, runtime_workspace, checks } = data;
  if (!isServiceMode(mode) || typeof revision !== "string" || !/^[1-9]\d{0,18}$/.test(revision)
    || typeof schema_version !== "number" || !Number.isSafeInteger(schema_version) || schema_version < 1
    || !stamp(observed_at_ms) || typeof identity_configured !== "boolean"
    || (runtime_workspace !== undefined && typeof runtime_workspace !== "boolean")
    || !Array.isArray(checks) || checks.length !== (runtime_workspace ? 0 : checkIds.length)) return fail();
  const items = (runtime_workspace ? [] : checkIds).map(id => {
    const item: unknown = checks.find(v => record(v) && v.check_id === id);
    if (!record(item)) return fail();
    const { status, checked_at_ms, valid_until_ms } = item;
    const reason_code = id === "owner" && item.reason_code === "owner_passkey_verified"
      ? "owner_session_verified" : item.reason_code;
    const reason = reason_code as Reason;
    const allowed = checkReasons[id] as Partial<Record<Reason, Status>>;
    const state = typeof reason_code === "string" && Object.hasOwn(allowed, reason_code) ? allowed[reason] : undefined;
    if (state === undefined || state !== status) return fail();
    const verified = state === "passed" || state === "expired";
    if (verified ? !stamp(checked_at_ms) || checked_at_ms > observed_at_ms : checked_at_ms !== undefined) return fail();
    if (id === "test_access") {
      if ((reason === "identity_missing") === identity_configured
        || (verified && (mode !== "qualification" || !stamp(valid_until_ms) || !stamp(checked_at_ms)
          || valid_until_ms < checked_at_ms || (state === "expired") !== (valid_until_ms <= observed_at_ms)))) return fail();
    }
    if (!(id === "test_access" && verified) && valid_until_ms !== undefined) return fail();
    return { id, reason, state, validUntil: stamp(valid_until_ms) ? valid_until_ms : undefined };
  });
  return { mode, revision, schemaVersion: schema_version, observedAt: observed_at_ms, identityConfigured: identity_configured, items };
}

export async function readReadiness(signal: AbortSignal) {
  return parseReadiness(await control("admin/operations/readiness", { signal }));
}
