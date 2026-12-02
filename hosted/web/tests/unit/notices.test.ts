import { expect, test } from "bun:test";
import { noticeFields, parseCustomerNotices, parseOwnerNotices } from "../../src/api/notices";

const id = "00000000-0000-4000-8000-000000000001";
const copy = { id, title: "模型更新", message: "Две строки.\n<b>Plain text.</b>" };
const at = Date.parse("2024-04-03T12:00:00Z");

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
