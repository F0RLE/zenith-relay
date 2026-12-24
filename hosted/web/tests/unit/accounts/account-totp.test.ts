import { expect, test } from "bun:test";
import { previewAccountTotp } from "@/features/owner/accounts/accountTotp";

const referenceSeed = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

test("account notes use the same six-digit SHA-1 vectors as Relay Desktop", async () => {
  for (const [now, code, expiresAtMs] of [
    [59_000, "287082", 60_000],
    [60_000, "359152", 90_000],
    [1_111_111_109_000, "081804", 1_111_111_110_000],
    [1_234_567_890_000, "005924", 1_234_567_920_000],
  ] as const) {
    expect(await previewAccountTotp(referenceSeed, now)).toEqual({
      code, expiresAtMs, validFromMs: expiresAtMs - 30_000,
    });
  }
});

test("formatted Base32 secrets work, but unsupported or incomplete input has no code", async () => {
  expect(await previewAccountTotp("gezd gnbv-gy3t\nqojq gezd gnbv-gy3t qojq===", 59_000))
    .toEqual(await previewAccountTotp(referenceSeed, 59_000));
  for (const invalid of ["", "abcdefg", "GEZDGNB0", "GEZD=GNBV", "ſEZDGNBV", "A".repeat(129)]) {
    expect(await previewAccountTotp(invalid, 59_000)).toBeNull();
  }
});
