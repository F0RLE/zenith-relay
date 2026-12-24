import { expect, spyOn, test } from "bun:test";
import { readKeys } from "@/api/customer/keys";

test("masked keys distinguish a missing observation from a malformed timestamp or leaked secret", async () => {
  const id = "01234567-89ab-4cde-8abc-0123456789ab";
  const base = { id, operation_id: id, name: "Fixture", prefix: "rlk_0123456789ab", status: "active",
    replaces_key_id: null, expires_at_s: 1900000000, allowed_models: null, model_policy_revision: "0" };
  const fetch = spyOn(globalThis, "fetch");
  function read(fields: Record<string, unknown>) {
    fetch.mockResolvedValueOnce(Response.json({ meta: { api_version: "1", request_id: id },
      data: { keys: [{ ...base, ...fields }], next_before: null } }));
    return readKeys();
  }
  try {
    for (const time of [null, 1795172520]) {
      expect((await read({ last_request_at_s: time })).keys[0]?.last_request_at_s).toBe(time);
    }
    for (const fields of [{}, { last_request_at_s: 0 }, { last_request_at_s: -1 }, { last_request_at_s: "1795172520" },
      { last_request_at_s: 1.5 }, { last_request_at_s: 253402300800 }, { last_request_at_s: null, secret: "fixture" }]) {
      await expect(read(fields)).rejects.toThrow("Invalid masked key");
    }
    expect((await read({ last_request_at_s: null, allowed_models: ["test-model"], model_policy_revision: "1" }))
      .keys[0]?.allowed_models).toEqual(["test-model"]);
    for (const fields of [{ allowed_models: [] }, { allowed_models: ["model", "model"] },
      { allowed_models: ["*"] }, { model_policy_revision: "9223372036854775808" }]) {
      await expect(read({ last_request_at_s: null, ...fields })).rejects.toThrow("Invalid masked key");
    }
    const budget = { monthly_limit_micro_usd: "9223372036854775807", budget_revision: "99", month_utc: "2026-12",
      month_charged_micro_usd: "11110000000000000000", month_reserved_micro_usd: "123456" };
    expect((await read({ last_request_at_s: null, ...budget })).keys[0]?.budget).toEqual(budget);
    for (const invalid of [{ budget_revision: undefined }, { month_reserved_micro_usd: null },
      { month_utc: "2026-13" }, { monthly_limit_micro_usd: "0" }, { monthly_limit_micro_usd: "9223372036854775808" },
      { month_charged_micro_usd: -1 }, { month_reserved_micro_usd: "0.01" }]) {
      await expect(read({ last_request_at_s: null, ...budget, ...invalid })).rejects.toThrow("Invalid key budget");
    }
  } finally { fetch.mockRestore(); }
});
