import { expect, test } from "bun:test";
import type { ModelContextPolicy } from "@/features/relay/api/types";
import { sameModelContextPolicy } from "@/features/relay/pages/pool/modelContextPolicy";

test("compares context policies by mode and custom tokens, independently of property order", () => {
  const policies: (ModelContextPolicy | undefined)[] = [
    undefined,
    { mode: "short" },
    { mode: "extended" },
    { mode: "custom", tokens: 128_000 },
    { mode: "custom", tokens: 256_000 },
  ];
  for (const [index, left] of policies.entries()) {
    for (const [otherIndex, right] of policies.entries()) {
      expect(sameModelContextPolicy(left, right === undefined ? undefined : { ...right }))
        .toBe(index === otherIndex);
    }
  }
  expect(sameModelContextPolicy({ mode: "custom", tokens: 128_000 }, { tokens: 128_000, mode: "custom" })).toBeTrue();
});
