import { expect, test } from "bun:test";
import { parseReadiness } from "../../src/api/ownerReadiness";

const checked = 1709251200000, expires = checked + 86400_000;
const snapshot = {
  mode: "qualification", revision: "2", observed_at_ms: checked, schema_version: 72, identity_configured: true,
  checks: [
    { check_id: "database", status: "passed", reason_code: "schema_matches", checked_at_ms: checked },
    { check_id: "owner", status: "passed", reason_code: "owner_session_verified", checked_at_ms: checked },
    { check_id: "test_access", status: "passed", reason_code: "test_access_approved", checked_at_ms: checked, valid_until_ms: expires },
    { check_id: "public_entry", status: "not_configured", reason_code: "public_https_missing" },
    { check_id: "capacity", status: "pending", reason_code: "test_offer_only" },
    { check_id: "payments", status: "pending", reason_code: "sandbox_only" },
    { check_id: "protection", status: "pending", reason_code: "limits_unverified" },
    { check_id: "recovery", status: "pending", reason_code: "restore_unverified" },
    { check_id: "funded_journey", status: "pending", reason_code: "journey_unverified" },
  ],
};
const withCheck = (id: string, fields: Record<string, unknown>) =>
  snapshot.checks.map(item => item.check_id === id ? { ...item, ...fields } : item);

test("the prior readiness code establishes a valid owner session, not the sign-in method", () => {
  const checks = withCheck("owner", { reason_code: "owner_passkey_verified" });
  expect(parseReadiness({ ...snapshot, checks }).items.find(v => v.id === "owner")?.reason).toBe("owner_session_verified");
});

test("a paid test listing and sandbox checkout do not pass launch checks", () => {
  expect(parseReadiness(snapshot).items.filter(v => v.state === "passed").map(v => v.id))
    .toEqual(["database", "owner", "test_access"]);
  for (const id of ["capacity", "payments"])
    expect(() => parseReadiness({ ...snapshot, checks: withCheck(id, { status: "passed", checked_at_ms: checked }) })).toThrow();
});

test("test approval requires qualification and expires at the server snapshot time", () => {
  expect(parseReadiness(snapshot).items.find(v => v.id === "test_access")?.validUntil).toBe(expires);
  expect(() => parseReadiness({ ...snapshot, mode: "maintenance" })).toThrow();
  expect(() => parseReadiness({ ...snapshot, identity_configured: false })).toThrow();
  expect(() => parseReadiness({ ...snapshot, observed_at_ms: expires })).toThrow();
  const expired = withCheck("test_access", { status: "expired", reason_code: "test_access_expired" });
  expect(parseReadiness({ ...snapshot, observed_at_ms: expires, checks: expired }).items[2]?.state).toBe("expired");
});
