import { describe, expect, test } from "bun:test";
import { parseOwnerUsageOverview } from "@/api/owner/ownerOverview";
import { ownerOverviewFixture } from "../../fixtures/ownerReports";
import { requestFixtures } from "../../fixtures/requests";
import { usageMetricsFixture } from "../../fixtures/overviewMetrics";

const sample = requestFixtures.find(row => row.accounting === "posted")!;

describe("overview time windows", () => {
  for (const hours of [24, 168, 720, 0] as const) {
    test(`hour range ${hours} preserves the selected rows, exact cutoff and continuous history`, () => {
      for (const model of [undefined, "demo-gpt"] as const) {
        const filter = model ? { hours, model } : { hours };
        const result = parseOwnerUsageOverview(ownerOverviewFixture(filter), filter);
        const rows = requestFixtures.filter(row => (!model || row.model === model)
          && Date.parse(row.startedAt) >= result.from && Date.parse(row.startedAt) < result.to);
        expect(result.totals.requests).toBe(BigInt(rows.length));
        expect(result.buckets[0]?.from).toBe(result.from);
        expect(result.buckets.at(-1)?.to).toBe(result.to);
        expect(result.buckets.length).toBeLessThanOrEqual(30);
        result.buckets.forEach((bucket, index) => {
          if (index) expect(bucket.from).toBe(result.buckets[index - 1]!.to);
          const selected = rows.filter(row => Date.parse(row.startedAt) >= bucket.from && Date.parse(row.startedAt) < bucket.to);
          expect(bucket.requests).toBe(BigInt(selected.length));
          expect(bucket.spend).toBe(selected.reduce((sum, row) => sum + (row.billing.postedMicroUsd ?? 0n), 0n));
        });
      }
    });
  }
});

test("generation speed counts only measured visible output after the first token", () => {
  const measured = {
    ...sample,
    execution: "completed" as const,
    tokens: { ...sample.tokens, output: 61, reasoning: 10 },
    timing: { firstTokenMs: 20, generationMs: 50, totalMs: 70 },
  };
  const unmeasured = [
    { ...measured, tokens: { ...measured.tokens, output: 62 } },
    { ...measured, tokens: { ...measured.tokens, reasoning: null } },
    { ...measured, execution: "failed" as const },
    { ...measured, timing: { ...measured.timing, totalMs: 49 } },
  ];
  expect(usageMetricsFixture([...unmeasured, measured]).activity).toMatchObject({
    speed_samples: 1n,
    generated_tokens: 50n,
    generation_ms: 50n,
    elapsed_ms: 70n,
    first_token_samples: 1n,
    first_token_ms: 20n,
  });
});
