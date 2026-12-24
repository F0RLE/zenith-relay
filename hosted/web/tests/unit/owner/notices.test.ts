import { expect, test } from "bun:test";
import { noticeFields, parseCustomerNotices, parseOwnerNotices } from "@/api/notices";
import { priceChange } from "@/features/models/priceChange";
import { inboxGroups } from "@/features/notifications/noticeCopy";

const id = "00000000-0000-4000-8000-000000000001";
const copy = { id, title: "模型更新", message: "Две строки.\n<b>Plain text.</b>" };
const at = Date.parse("2024-04-03T12:00:00Z");

test("price notices compare exact pinned bands, not current catalog rates or inferred cache durations", () => {
  const rates = { input: "0.000000400000", cached: "0.000000000000", output: "5.000000000000" };
  const event = { model: "fixture-text", action: "price", effective_at_s: at / 1000 + 86400, rates,
    protocol: "messages", previous_terms: { ...rates, short: "1", long: "2" }, applied: true,
    terms: { ...rates, short: "1.0", long: "2", bands: [{ after: 128000, rates: { short: "0", long: "1.999999999999" } }] } };
  const item = { ...copy, model_change: event, published_at_ms: at, read: false };
  const notices = parseCustomerNotices({ items: [item, { ...item, id: id.replace(/1$/, "2") }] });
  const change = notices[0]!.modelChange!;
  if (change.action !== "price") throw new Error("Missing price");
  const price = priceChange(change);
  expect(price.trend).toBe("down");
  expect(price.bands.map(b => b.after)).toEqual([128000]);
  expect(price.bands[0]!.rows.map(r => [r.component, r.to])).toEqual([["cacheWrite5m", "0"], ["cacheWrite1h", "1.999999999999"]]);
  expect(inboxGroups(notices)).toHaveLength(1);
  expect(inboxGroups([notices[0]!, { ...notices[1]!, publishedAt: at + 60000 }])).toHaveLength(2);
  for (const patch of [{ protocol: "bad" }, { previous_terms: null }, { terms: { ...rates, output: "10" } }, { applied: 1 }])
    expect(() => parseCustomerNotices({ items: [{ ...item, model_change: { ...event, ...patch } }] })).toThrow();
});

test("catalog comparisons include unchanged rates and resolve group selections across both sets of thresholds", () => {
  const rates = { input: "1", cached: "0", output: "2" };
  const event = { model: "fixture-text", action: "price" as const, effective_at_s: at / 1000, rates,
    previous_terms: { ...rates, bands: [{ after: 272000, rates: { input: "3" } }] },
    terms: { ...rates, bands: [{ after: 128000, rates: { input: "4" } }] } };
  const selected = (after: number) => priceChange(event, after).bands.map(b => [b.after, b.end,
    ...b.rows.map(r => [r.from, r.to])]);
  expect(selected(0)).toEqual([[0, 128000, ["1", "1"], ["2", "2"], ["0", "0"]]]);
  expect(selected(200000)).toEqual([[128000, 272000, ["1", "4"], ["2", "2"], ["0", "0"]]]);
  expect(selected(272000)).toEqual([[272000, undefined, ["3", "4"], ["2", "2"], ["0", "0"]]]);
  expect(priceChange(event, 128000).trend).toBe("up");
  expect(priceChange(event).bands.map(b => b.after)).toEqual([128000, 272000]);
});

test("notice fields are bounded by the form's UTF-16 lengths and preserve plain text", () => {
  expect(noticeFields("  " + copy.title, copy.message + " ")).toEqual({ title: copy.title, message: copy.message });
  expect(noticeFields("🔔".repeat(60), "X".repeat(4000))).toBeDefined();
  for (const [title, message] of [[" ", "Message"], ["🔔".repeat(61), "Body"], ["Title", "Q".repeat(4001)], ["Title", "X\u0000Y"]])
    expect(noticeFields(title!, message!)).toBeUndefined();
});

test("a draft is owner-only and cannot be rendered as delivered without a receipt", () => {
  const draft = { ...copy, revision: 1, published_at_ms: null, recipient_count: null };
  expect(parseOwnerNotices({ items: [draft] })).toEqual([{ ...copy, revision: 1, publishedAt: null, recipients: null }]);
  expect(() => parseOwnerNotices({ items: [{ ...draft, published_at_ms: at }] })).toThrow();
  expect(() => parseCustomerNotices({ items: [draft] })).toThrow();
  expect(parseCustomerNotices({ items: [{ ...copy, published_at_ms: at, read: true }] }))
    .toEqual([{ ...copy, publishedAt: at, read: true }]);
});

test("a service-generated suspension carries only a validated published model ID", () => {
  const event = { ...copy, suspended_model: "fixture-text", published_at_ms: at };
  expect(parseCustomerNotices({ items: [{ ...event, read: false }] }))
    .toEqual([{ ...copy, suspendedModel: "fixture-text", publishedAt: at, read: false }]);
  expect(() => parseOwnerNotices({ items: [{ ...event, revision: 1, published_at_ms: null, recipient_count: null }] })).toThrow();
  for (const model of [" leading-space", "trailing\n", "x".repeat(129), {}, null])
    expect(() => parseCustomerNotices({ items: [{ ...event, suspended_model: model, read: false }] })).toThrow();
});

test("corrections retain delivery time and pending plan controls belong only to active announcements", () => {
  const published = { ...copy, published_at_ms: at, revision: 2, recipient_count: 1, read: true };
  const corrected = { ...published, edited_at_ms: at + 500 };
  expect(parseCustomerNotices({ items: [corrected] })[0]).toMatchObject({ read: true, publishedAt: at, editedAt: at + 500 });
  const plan = { id, revision: "12" };
  const withdrawal = { model: "fixture-text", action: "withdraw", rates: null, effective_at_s: at / 1000 + 86400 };
  const scheduled = { ...published, model_change: withdrawal, pending_plan: plan };
  expect(parseOwnerNotices({ items: [scheduled] })[0]?.pendingPlan).toEqual(plan);
  expect(parseCustomerNotices({ items: [scheduled] })[0]).not.toHaveProperty("pendingPlan");
  for (const item of [{ ...published, pending_plan: plan }, { ...scheduled, edited_at_ms: at },
    { ...scheduled, model_change: { ...withdrawal, action: "cancel" } },
    { ...scheduled, pending_plan: { ...plan, revision: "0" } }, { ...scheduled, pending_plan: { ...plan, id: "bad" } }])
    expect(() => parseOwnerNotices({ items: [item] })).toThrow();
});

test("inbox bounds include pending and closed model notices without crowding out service notices", () => {
  const wire = { ...copy, published_at_ms: at, read: false, revision: 1, recipient_count: 1 };
  const fixtures = (n: number) => Array.from({ length: n }, (_, index) => ({
    ...wire, id: id.slice(0, -3) + (index + 1).toString(16).padStart(3, "0"),
  }));
  expect(parseCustomerNotices({ items: fixtures(96) })).toHaveLength(96);
  expect(() => parseCustomerNotices({ items: fixtures(97) })).toThrow();
  expect(parseOwnerNotices({ items: fixtures(112) })).toHaveLength(112);
  expect(() => parseOwnerNotices({ items: fixtures(113) })).toThrow();
});

test("schedule notices preserve UTC, exact rates and cancelled or withdrawn outcomes", () => {
  const stamp = at / 1000 + 86400;
  const model = "fixture-text";
  const rates = { input: "0.000000400000", cached: "0.000000000000", output: "5.000000000000" };
  const published = { ...copy, published_at_ms: at, read: false, revision: 1, recipient_count: 1 };
  const change = { model, effective_at_s: stamp, action: "price", rates };
  for (const event of [change, { ...change, action: "withdraw", rates: null }, { ...change, action: "cancel", rates: null }]) {
    const items = [{ ...published, model_change: event }];
    expect(parseCustomerNotices({ items })[0]?.modelChange).toEqual(event);
    expect(parseOwnerNotices({ items })[0]?.modelChange).toEqual(event);
  }
  for (const malformed of [
    { ...change, effective_at_s: stamp + 0.1 }, { ...change, effective_at_s: "2024-04-04" },
    { ...change, model: "Bad ID" }, { ...change, action: "enabled" }, { ...change, action: "cancel" },
    { ...change, action: "withdraw", rates: undefined }, { ...change, rates: null },
    { ...change, rates: { ...rates, input: "0.0000004" } }, { ...change, rates: { ...rates, internal_cost: "9" } },
  ]) {
    const items = [{ ...published, model_change: malformed }];
    expect(() => parseCustomerNotices({ items })).toThrow();
    expect(() => parseOwnerNotices({ items })).toThrow();
  }
  expect(() => parseOwnerNotices({ items: [{ ...published, published_at_ms: null, recipient_count: null,
    model_change: change }] })).toThrow();
  expect(() => parseCustomerNotices({ items: [{ ...published, suspended_model: model, model_change: change }] })).toThrow();
});
