import { expect, spyOn, test } from "bun:test";
import { readKeys } from "../../src/api/keys";

test("masked keys distinguish a missing observation from a malformed timestamp or leaked secret", async () => {
  const id = "01234567-89ab-4cde-8abc-0123456789ab";
  const base = { id, operation_id: id, name: "Fixture", prefix: "rlk_0123456789ab", status: "active",
    replaces_key_id: null, expires_at_s: 1900000000 };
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
  } finally { fetch.mockRestore(); }
});
