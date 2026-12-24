import { expect, spyOn, test } from "bun:test";
import { ControlError, control, controlResponse, isNonNilUuid, isUnixMillis, isUnixSeconds, isUuid, shouldDiscardReadSnapshot } from "@/api/control";
import { changeFailure, readFailure } from "@/features/changeFailure";

test("control errors retain correlation and delay, not untrusted messages, fields or permission to replay a write", async () => {
  const id = "a1b2c3d4-5e6f-7890-abcd-1234567890ab";
  const stub = spyOn(globalThis, "fetch");
  try {
    for (const method of ["GET", "PUT", "POST", "DELETE"]) {
      stub.mockResolvedValueOnce(Response.json({ error: { code: "future_v2", request_id: id, retryable: true,
        message: "private", details: { token: "private" } } }, { status: 503, headers: { "Retry-After": "25" } }));
      const error = await controlResponse("keys", { method }).catch(e => e);
      expect(error).toBeInstanceOf(ControlError);
      expect(error).toMatchObject({ status: 503, requestId: id, code: "future_v2", retryAfterSeconds: 25, retryable: method === "GET" });
      expect(JSON.stringify(error)).not.toContain("private");
      expect(readFailure(error)).toBe("read.server");
      expect(changeFailure(error, "change.unknown")).toBe("change.unknown");
    }
    stub.mockResolvedValueOnce(Response.json({ error: { code: "private text", request_id: "private", retryable: "true" } },
      { status: 429, headers: { "Retry-After": "-1" } }));
    const failure = await controlResponse("keys").catch(e => e);
    expect(JSON.stringify(failure)).not.toContain("private");
    expect(failure.retryAfterSeconds).toBeUndefined();
    expect(failure.retryable).toBe(false);
    expect(readFailure(failure)).toBe("read.limited");
    stub.mockResolvedValueOnce(Response.json({ error: { code: "constructor" } }, { status: 409 }));
    const inherited = await controlResponse("keys").catch(e => e);
    expect(inherited.code).toBeUndefined();
    expect(changeFailure(inherited, "change.unknown")).toBe("change.conflict");
    for (const body of [new Response("<html>private"), new Response("{", { headers: { "Content-Type": "application/json" } }),
      Response.json({ meta: { api_version: "2", request_id: id }, data: {} }),
      Response.json({ meta: { api_version: "1", request_id: "not-a-uuid" }, data: {} })]) {
      stub.mockResolvedValueOnce(body);
      const error = await control("keys").catch(e => e);
      expect(readFailure(error)).toBe("read.invalid");
      expect(changeFailure(error, "change.unknown")).toBe("change.invalidReply");
    }
    expect(readFailure(new Error("unknown"))).toBe("unavailable.server");
    expect(readFailure(new DOMException("", "TimeoutError"))).toBe("report.timeout");
    expect(readFailure(new TypeError())).toBe("unavailable.server");
    stub.mockRejectedValueOnce(new TypeError("private transport detail"));
    const disconnected = await control("keys").catch(e => e);
    expect(readFailure(disconnected)).toBe("report.network");
    expect(changeFailure(disconnected, "change.unknown")).toBe("change.unknown");
    expect(String(disconnected)).not.toContain("private");
  } finally { stub.mockRestore(); }
});

test("wire UUID checks distinguish canonical text from a required non-nil identifier", () => {
  const uuid = "a1b2c3d4-5e6f-7890-abcd-1234567890ab";
  const nil = "00000000-0000-0000-0000-000000000000";
  expect(isUuid(uuid)).toBe(true);
  expect(isNonNilUuid(uuid)).toBe(true);
  expect(isUuid(nil)).toBe(true);
  expect(isNonNilUuid(nil)).toBe(false);
  for (const value of [null, undefined, 1, [uuid], { toString: () => uuid }, uuid.toUpperCase(),
    uuid + "\n", " " + uuid, uuid.slice(1), uuid.replace("-", "_")]) {
    expect(isUuid(value)).toBe(false);
    expect(isNonNilUuid(value)).toBe(false);
  }
});

test("wire timestamps preserve integer bounds separately for seconds and milliseconds", () => {
  for (const [accept, upper] of [
    [isUnixSeconds, 253_402_300_799], [isUnixMillis, 253_402_300_799_999],
  ] as const) {
    expect(accept(1)).toBe(true);
    expect(accept(upper)).toBe(true);
    for (const value of [0, -1, 1.5, null, undefined, "1", NaN, Infinity, upper + 1]) {
      expect(accept(value)).toBe(false);
    }
  }
});

test("resource reads discard stale snapshots on rejection but retain them during temporary failure", () => {
  for (const status of [400, 401, 403, 404, 409, 422, 499])
    expect(shouldDiscardReadSnapshot(new ControlError(status))).toBe(true);
  for (const status of [429, 500, 503])
    expect(shouldDiscardReadSnapshot(new ControlError(status))).toBe(false);
  expect(shouldDiscardReadSnapshot(new TypeError("Network error"))).toBe(false);
});

test("control requests stay inside the same-origin API namespace", async () => {
  const fetch = spyOn(globalThis, "fetch").mockResolvedValue(new Response("{}"));
  try {
    for (const path of ["", "../admin", "admin/../keys", "admin/%2e%2e/keys", "/keys", "//example.test",
      "https://example.test", "keys#fragment", "keys\\other", "keys\n", "keys//other", "keys/."])
      await expect(controlResponse(path)).rejects.toThrow("Invalid control path");
    expect(fetch).not.toHaveBeenCalled();
    const controller = new AbortController();
    await controlResponse("admin/usage/requests?model=a%2Fb&before=123", {
      mode: "cors", credentials: "include", redirect: "follow", cache: "force-cache", signal: controller.signal,
    });
    expect(fetch).toHaveBeenCalledWith("/api/hosted/v1/admin/usage/requests?model=a%2Fb&before=123", expect.objectContaining({
      mode: "same-origin", credentials: "same-origin", redirect: "error", cache: "no-store",
    }));
    const signal = (fetch.mock.calls[0][1] as RequestInit).signal!;
    expect(signal.aborted).toBe(false);
    controller.abort();
    expect(signal.aborted).toBe(true);
  } finally { fetch.mockRestore(); }
});
