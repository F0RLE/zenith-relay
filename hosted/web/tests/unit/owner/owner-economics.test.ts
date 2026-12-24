import { expect, test } from "bun:test";
import { parseEconomics, validMonth } from "@/api/owner/ownerEconomics";
import { parseCustomerNotices, parseOwnerInbox } from "@/api/notices";
import { exceedsSale } from "@/features/owner/pricing/SupplierPrices";
import { ownerEconomicsFixture } from "../../fixtures/ownerReports";

const month = "2024-02";
const id = "00000000-0000-4000-8000-000000000001";

test("revenue nets credits and preserves signed microUSD above the JS safe range", () => {
  const report = ownerEconomicsFixture(month);
  const loss = 9_007_199_254_740_997n;
  const purchase = loss + 17n;
  const breakdown = ["day", "model", "source"].map((kind, i) => ({
    kind, key: ["2024-02-29", "test", id][i], label: null, revenue: String(-loss),
    purchase: String(purchase), failed: "1", probes: "2", missing: "1",
  }));
  const data = parseEconomics({ ...report, breakdown, purchase: String(purchase), debits: "0", credits: String(loss),
    accounted_margin: String(-loss - purchase - 20_000_000n), outstanding: "17", unpriced: true }, month);
  expect(data.margin).toBe(-loss - purchase - data.subscriptions);
  expect(data.rows[0]?.revenue).toBe(-loss);
  expect(data.outstanding).toBe(17n);
  expect(data.unpriced).toBe(true);
});

test("invalid dimensions, duplicate entries and inconsistent postings are not displayed as profit", () => {
  const r = ownerEconomicsFixture(month);
  expect(parseEconomics(r, month).expenses[0]?.amount).toBe(20_000_000n);
  const [day, ...rest] = r.breakdown;
  for (const change of [{ currency: "EUR" }, { purchase: 1 }, { credits: "-1" }, { accounted_margin: "0" },
    { month: "2024-01" }, { subscription_entries: "0" }, { expenses: [] }, { breakdown: rest },
    { breakdown: [...r.breakdown, day] }, { breakdown: [{ ...day, key: "2024-02-30" }, ...rest] },
    { breakdown: [{ ...day, probes: day!.purchase }, ...rest] }]) {
    expect(() => parseEconomics({ ...r, ...change }, month)).toThrow();
  }
  for (const value of ["2024-00", "2024-13", "2024-01-01", "1999-12"]) expect(validMonth(value)).toBe(false);
});

test("sale floor compares both sides of a threshold and individual cache lifetimes", () => {
  const one = "1.000000000000", more = "1.000000000001";
  const base = { input: one, output: one, cached: one, short: one, long: one };
  for (const component of Object.keys(base)) {
    const rates = { [component]: more };
    const buy = { ...base, bands: [{ after: 100, rates }] };
    expect(exceedsSale(buy, buy)).toBe(false);
    expect(exceedsSale({ ...base, bands: [{ after: 101, rates }] }, buy)).toBe(true);
    expect(exceedsSale({ ...base, bands: [{ after: 99, rates }] }, buy)).toBe(false);
  }
});

test("owner cost alerts never enter the customer inbox or masquerade as payouts", () => {
  const cost = { source: "Supplier 1", model: "test-text" };
  const base = { id, published_at_ms: 1_700_000_000_000, read: false };
  const notice = { ...base, supplier_cost: cost };
  expect(parseOwnerInbox({ items: [notice] })[0]?.supplierCost).toEqual(cost);
  expect(parseOwnerInbox({ items: [{ ...base, referral_event: "requested" }] })[0]?.referralEvent).toBe("requested");
  expect(() => parseCustomerNotices({ items: [notice] })).toThrow();
  expect(() => parseOwnerInbox({ items: [{ ...notice, referral_event: "paid" }] })).toThrow();
  expect(() => parseOwnerInbox({ items: [{ ...notice, supplier_cost: { ...cost, model: "" } }] })).toThrow();
});
