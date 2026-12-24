import { expect, test } from "bun:test";
import { ControlError } from "@/api/control";
import { parseOverview, readUsageReceipt, usageLink } from "@/api/usage/usageReport";
import { reportReadError, reportView, retainReceipt } from "@/features/usage/ReportTools";

const report = "db86359e-23f8-4bf8-9dca-989e8f582e3b";
const keyId = "a19e516a-9a68-4e90-a2d5-01ca6fc31880";
const stamp = Date.UTC(2024, 2, 1, 0, 30, 0, 123);
const empty = { requests: 0, token_samples: 0, partial_tokens: 0, total_tokens: "0", spend_micro_usd: "0", unsettled: 0 };
const unknown = { ...empty, requests: 1, total_tokens: null, unsettled: 1 };
const exact = { ...empty, requests: 1, token_samples: 1, total_tokens: "9223372036854775808", spend_micro_usd: "9007199254740993" };
const payload = () => ({
  report_id: report, hours: 24, as_of_ms: stamp, from_ms: stamp - 86400000, to_ms: stamp, model: null, bucket: null,
  key_id: null, execution: null, currency: "USD", precision: 6, coverage: "complete", models: ["fixture"],
  keys: [{ id: keyId, name: "Client", prefix: "rlk_a19e516a9a68" }],
  buckets: [unknown, exact, ...Array.from({ length: 22 }, () => empty)], totals: { ...exact, requests: 2, unsettled: 1 },
});

test("a report preserves exact integer values, separate incomplete counts and UTC bounds", () => {
  const view = parseOverview(payload(), { report });
  expect(view.totals.activity).toBeNull();
  expect(view.totals.spend).toBe(9007199254740993n);
  expect(view.totals.tokens).toBe(9223372036854775808n);
  expect(view.buckets.map(b => b.tokens).slice(0, 3)).toEqual([null, 9223372036854775808n, 0n]);
  expect(view.buckets.at(-1)?.to).toBe(stamp);
  expect(view.keys[0]?.id).toBe(keyId);
});

test("activity reconciles exact sums while allowing empty buckets and unmeasured timing", () => {
  const p = payload();
  const activity = {
    input_tokens: "9223372036854775800", output_tokens: "8",
    cache_read_tokens: "2", cache_input_tokens: "9223372036854775800", cache_write_tokens: "0",
    speed_samples: "1", generated_tokens: "7", generation_ms: "100", elapsed_ms: "170",
    first_token_samples: "0", first_token_ms: null,
  };
  const zero = {
    input_tokens: null, output_tokens: null, cache_read_tokens: null, cache_input_tokens: null, cache_write_tokens: null,
    speed_samples: "0", generated_tokens: null, generation_ms: null, elapsed_ms: null,
    first_token_samples: "0", first_token_ms: null,
  };
  const buckets = [{ ...unknown, activity: zero }, { ...exact, activity }, ...p.buckets.slice(2)];
  const totals = { ...p.totals, activity };
  const stats = parseOverview({ ...p, totals, buckets }, { report });
  expect(stats.buckets[0]?.activity?.cache_read_tokens).toBeNull();
  expect(stats.buckets[2]?.activity).toBeNull();
  expect(stats.totals.activity).toMatchObject({
    input_tokens: 9223372036854775800n, cache_write_tokens: 0n, generation_ms: 100n, first_token_ms: null,
  });
  expect(() => parseOverview({ ...p, buckets, totals: { ...totals, activity: { ...activity, cache_read_tokens: "1" } } }, { report })).toThrow();
  for (const malformed of [
    { ...activity, cache_input_tokens: "0" },
    { ...activity, input_tokens: "4" },
    { ...activity, first_token_samples: "1", first_token_ms: "71" },
    { ...activity, first_token_samples: "2", first_token_ms: "0" },
  ]) {
    expect(() => parseOverview({ ...p, totals: { ...totals, activity: malformed },
      buckets: [buckets[0], { ...exact, activity: malformed }, ...buckets.slice(2)] }, { report })).toThrow();
  }
});

test("mixed snapshots, mismatched aggregates and unsupported coverage fail closed", () => {
  const p = payload();
  for (const v of [
    { ...p, report_id: "other" }, { ...p, as_of_ms: stamp + 1 }, { ...p, coverage: "partial" },
    { ...p, totals: { ...p.totals, spend_micro_usd: "9007199254740992" } },
    { ...p, buckets: [empty, ...p.buckets.slice(1)] }, { ...p, models: ["fixture", "fixture"] },
    { ...p, key_id: keyId }, { ...p, execution: "failed" },
    { ...p, keys: [{ id: keyId, name: "Client", prefix: "rlk_some_other_key" }] },
  ]) expect(() => parseOverview(v, { report })).toThrow();
});

test("customer metrics validate evidence and field bounds even when the buckets match", () => {
  const p = payload();
  for (const totals of [
    { ...unknown, total_tokens: "0" },
    { ...exact, token_samples: 2 },
    { ...unknown, partial_tokens: 2 },
    { ...unknown, unsettled: 2 },
    { ...empty, spend_micro_usd: "1" },
    { ...unknown, requests: -1 },
    { ...unknown, requests: 1.5 },
    { ...unknown, requests: Number.MAX_SAFE_INTEGER + 1 },
    { ...unknown, requests: "1" },
    { ...exact, spend_micro_usd: "1".repeat(25) },
  ]) {
    const buckets = [totals, ...p.buckets.slice(1).map(() => empty)];
    expect(() => parseOverview({ ...p, totals, buckets }, { report })).toThrow("Invalid usage report");
  }
});

test("a drill-down preserves period, bucket and exact model, including names that resemble a default", () => {
  for (const model of ["all", "name:v1/next"]) {
    const url = new URL(usageLink({ report, bucket: 0, model, keyId, execution: "uncertain" }, 720), "http://localhost");
    expect(reportView(false, url.search)).toEqual({ pinned: report, bucket: 0, model, keyId, execution: "uncertain", hours: 720, id: undefined });
  }
  expect(reportView(false, "?bucket=0")).toBeNull();
  expect(reportView(true, "?id=" + report)).toBeNull();
  expect(reportView(false, "?execution=confirmed")).toBeNull();
  expect(reportView(false, "?model=a&model=b")).toBeNull();
  expect(reportView(false, "?id=" + report + "&key_id=" + keyId)).toBeNull();
});

test("the extra filters round-trip without leaking into overview or unpinned receipts", () => {
  const filter = { report, accounting: "settled", protocol: "responses", transport: "websocket", search: "ABCD-", today: true } as const;
  const url = new URL(usageLink(filter, 24), "http://localhost");
  expect(reportView(false, url.search)).toMatchObject({
    pinned: report, accounting: "settled", protocol: "responses", transport: "websocket", search: "ABCD-", today: true,
  });
  expect(reportView(false, "")).toMatchObject({ today: true, hours: 24 });
  expect(reportView(true, "")?.today).toBeUndefined();
  expect(reportView(true, url.search)).toBeNull();
  for (const query of ["?today=true&hours=720", "?today=false", "?protocol=toString", "?search=%00",
    "?search=" + "x".repeat(65), `?id=${report}&transport=http`]) expect(reportView(false, query)).toBeNull();
});

test("finished and completed counts must be in range and reconcile with the chart buckets", () => {
  const p = payload();
  const buckets = p.buckets.map((bucket, i) => ({ ...bucket, completed: i === 1 ? 1 : 0, finished: i === 1 ? 1 : 0 }));
  expect(parseOverview({ ...p, buckets, totals: { ...p.totals, completed: 1, finished: 1 } }, { report }).totals.outcome)
    .toEqual({ completed: 1, finished: 1 });
  for (const outcome of [{ completed: 2, finished: 1 }, { completed: 1, finished: 3 }, { completed: 0, finished: 1 }])
    expect(() => parseOverview({ ...p, buckets, totals: { ...p.totals, ...outcome } }, { report })).toThrow();
});

test("receipt timings preserve older snapshots and reject unmeasured generation rates", () => {
  const receipt = {
    request_id: report, key_id: keyId, model: "fixture", currency: "USD", precision: 6,
    started_at_ms: stamp, started_at_s: Math.floor(stamp / 1000), usage_quality: "final",
    execution: "completed", accounting: "settled", basis: "provider_final", tariff_revision: "1",
    input_tokens: "12", output_tokens: "8", cached_tokens: "0", total_tokens: "20",
    hold_micro_usd: "20", charge_micro_usd: "12", credit: null, wallet_receipt_id: keyId,
  };
  expect(readUsageReceipt(receipt)).toMatchObject({ elapsed: null, generation: null });
  expect(readUsageReceipt({ ...receipt, elapsed_ms: 0, generation_tokens_per_second: null }))
    .toMatchObject({ elapsed: 0, generation: null });
  expect(readUsageReceipt({ ...receipt, elapsed_ms: 305, generation_tokens_per_second: 16.25 }))
    .toMatchObject({ elapsed: 305, generation: 16.25 });
  expect(readUsageReceipt({ ...receipt, elapsed_ms: 305, first_token_ms: 42, protocol: "messages", transport: "http",
    cache_write_usage: { write_tokens: "2" } }))
    .toMatchObject({ firstToken: 42, protocol: "messages", transport: "http", cacheWrite: 2n });
  expect(readUsageReceipt({ ...receipt, cache_write_usage: { state: "invalid" } }).cacheWrite).toBeNull();
  for (const extra of [
    { elapsed_ms: 90001 }, { elapsed_ms: "42" }, { generation_tokens_per_second: 10 },
    { elapsed_ms: 0, generation_tokens_per_second: 10 },
    { elapsed_ms: 42, generation_tokens_per_second: 0 },
    { elapsed_ms: 42, generation_tokens_per_second: 1001 },
    { first_token_ms: 0 }, { elapsed_ms: 42, first_token_ms: 42 }, { protocol: "other" }, { transport: "other" },
    { execution: "incomplete", elapsed_ms: 42 },
  ]) expect(() => readUsageReceipt({ ...receipt, ...extra })).toThrow();
});

test("only temporary read failures retain the last receipt", () => {
  for (const failure of [
    new ControlError(503, "customer_unavailable"), new ControlError(503, "admin_unavailable"),
    new ControlError(502, "relay_edge_refused"), new ControlError(429),
    new TypeError("Network error"), new DOMException("Timeout", "TimeoutError"),
  ]) expect(retainReceipt(reportReadError(failure))).toBe(true);
  for (const failure of [
    new ControlError(401), new ControlError(403), new ControlError(404),
    new ControlError(404, "report_not_found"), new ControlError(400),
  ]) expect(retainReceipt(reportReadError(failure))).toBe(false);
});
