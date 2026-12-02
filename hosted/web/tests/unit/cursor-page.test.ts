import { expect, spyOn, test } from "bun:test";
import { readTopUps } from "../../src/api/checkout";
import { isUuid } from "../../src/api/control";
import { parseIdCursorPage } from "../../src/api/cursorPage";
import { readWalletHistory } from "../../src/api/history";
import { readKeys } from "../../src/api/keys";
import { readRefundCases } from "../../src/api/refunds";

const id = "01234567-89ab-4cde-8abc-0123456789ab";
const other = "89abcdef-0123-4abc-abcd-0123456789ab";

function response(data: unknown) {
  return Response.json({ meta: { api_version: "1", request_id: id }, data });
}

test("ID pages keep the cursor on the last visible row and reject malformed pages", () => {
  const parse = (rows: unknown, next: unknown) => parseIdCursorPage(rows, next, row => {
    if (!isUuid(row)) throw new Error("Invalid row");
    return { id: row };
  }, "Invalid page");
  const rows = Array.from({ length: 32 }, (_, index) =>
    `01234567-89ab-4cde-8abc-${index.toString(16).padStart(12, "0")}`);
  const last = rows.at(-1)!;
  expect(parse(rows, last)).toEqual({ items: rows.map(id => ({ id })), next: last });
  expect(parse([], null)).toEqual({ items: [], next: null });
  for (const [items, cursor] of [
    [null, null], [[...rows, id], null], [[id, id], null],
    [[id, other], id], [[], id], [[id], undefined], [[id], `${id}.signed`],
  ] as const) expect(() => parse(items, cursor)).toThrow("Invalid page");
  expect(() => parse(["malformed"], null)).toThrow("Invalid row");
});

test("key and payment recovery accept only the requested operation", async () => {
  const fetch = spyOn(globalThis, "fetch");
  const key = { id, operation_id: id, name: "Fixture", prefix: "rlk_0123456789ab", status: "active",
    replaces_key_id: null, expires_at_s: 1900000000, last_request_at_s: null };
  const payment = { id, operation_id: id, quote_id: id, label: "Fixture", created_at_s: 1, currency: "USD",
    credit_micro_usd: "10000000", payable_minor: "1000", state: "awaiting_payment", receipt_id: null,
    can_resume: true, refundable_micro_usd: "0", refund: null };
  try {
    for (const { path, field, row, duplicate, read } of [
      { path: "keys", field: "keys", row: key, duplicate: { ...key, id: other, prefix: "rlk_89abcdef0123" }, read: readKeys },
      { path: "payments", field: "items", row: payment, duplicate: { ...payment, id: other }, read: readTopUps },
    ]) {
      fetch.mockResolvedValueOnce(response({ [field]: [row], next_before: null }));
      const page = await read({ operation_id: id });
      expect(("keys" in page ? page.keys : page.items).map(item => item.id)).toEqual([id]);
      expect(page.next).toBeNull();
      expect(fetch).toHaveBeenLastCalledWith(`/api/hosted/v1/${path}?operation_id=${id}`, expect.any(Object));
      for (const items of [[{ ...row, operation_id: other }], [row, duplicate]]) {
        fetch.mockResolvedValueOnce(response({ [field]: items, next_before: null }));
        await expect(read({ operation_id: id })).rejects.toThrow(/Invalid (key|payment) page/);
      }
    }
  } finally {
    fetch.mockRestore();
  }
});

test("wallet and refund pages preserve their own selection checks", async () => {
  const fetch = spyOn(globalThis, "fetch");
  const wallet = { id, kind: "payment_credit", posted_at_s: 1, amount_micro_usd: "10000", request_id: null, refund_id: null };
  const refund = { id, payment_id: id, state: "requested", requested_at_s: 1, amount_micro_usd: "10000",
    receipt_id: null, label: "Fixture", workspace_id: id };
  try {
    for (const { row, read } of [
      { row: wallet, read: (selected: string) => readWalletHistory(24, { id: selected }) },
      { row: refund, read: readRefundCases },
    ]) {
      fetch.mockResolvedValueOnce(response({ items: [row], next_before: null }));
      expect((await read(id)).items.map(item => item.id)).toEqual([id]);
      fetch.mockResolvedValueOnce(response({ items: [row], next_before: null }));
      await expect(read(other)).rejects.toThrow();
    }
  } finally {
    fetch.mockRestore();
  }
});
