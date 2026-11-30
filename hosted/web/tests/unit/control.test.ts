import { expect, spyOn, test } from "bun:test";
import { controlResponse, isUnixMillis, isUnixSeconds } from "../../src/api/control";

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
