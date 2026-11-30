import { expect, test } from "bun:test";
import { parseCatalogIdentity } from "../../src/api/catalog";
import { parseConnections } from "../../src/api/connections";
import { parseDesktopPoolPreview } from "../../src/api/desktopPool";
import { qualifiedSourceEndpoint, qualifiedSourceWire, validDeclaredModel } from "../../src/api/sourceIntake";

const source = (n: number) => ({
  id: "00000000-0000-0000-0000-" + String(n).padStart(12, "0"), label: null,
  credential_state: "stored", proxy_bound: false, verified_models: [],
  serving: { revision: "0", state: "enabled", in_pool: false, draining: false },
});
test("a saved source is visible without a label, proxy or current model observations", () => {
  const page = { items: [source(1)], next_after: null };
  expect(parseConnections(page)).toEqual(page);
  expect(parseConnections({ items: [], next_after: null }, source(1).id).items).toEqual([]);
});
test("connection pages cannot repeat rows or advance past unreturned sources", () => {
  const rows = Array.from({ length: 32 }, (_, i) => source(i + 1));
  expect(parseConnections({ items: rows, next_after: rows[31].id }).next_after).toBe(rows[31].id);
  for (const [items, next] of [[rows, rows[0].id], [[rows[0]], rows[0].id], [[rows[0],rows[0]], null],
    [[rows[1],rows[0]], null], [[...rows,source(33)], null]]) {
    expect(() => parseConnections({ items, next_after: next })).toThrow();
  }
  expect(() => parseConnections({ items: rows, next_after: null }, rows[0].id)).toThrow();
});
test("invalid observation or binding data is not rendered as verified inventory", () => {
  const active = { ...source(2), label: "Reviewed source", proxy_bound: true, verified_models: ["A","a"] };
  expect(parseConnections({ items: [active], next_after: null }).items).toEqual([active]);
  for (const change of [{ label: "\nname" }, { credential_state: "revoked" }, { credential_state: "online" }, { proxy_bound: 1 },
    { verified_models: ["model\n"] }, { verified_models: ["a","a"] }, { verified_models: ["a","A"] }, { verified_models: null }]) {
    expect(() => parseConnections({ items: [{ ...active, ...change }], next_after: null })).toThrow();
  }
});
test("only a stored source has a revisioned serving state", () => {
  const revoked = { ...source(1), credential_state: "revoked", serving: null };
  const paused = { ...source(2), serving: { revision: "1", state: "paused", in_pool: true, draining: false } };
  const trashed = { ...source(3), serving: { revision: "2", state: "trashed", in_pool: false, draining: true } };
  expect(parseConnections({ items: [revoked, paused, trashed], next_after: null }).items).toEqual([revoked, paused, trashed]);
  for (const change of [{ revision: 1 }, { revision: "0" }, { revision: "01" }, { revision: "1\n" },
    { state: "ready" }, { revision: "9223372036854775808" }, { state: "trashed" },
    { state: "enabled", draining: true }, { draining: "false" }, { in_pool: undefined }]) {
    const serving = { ...paused.serving, ...change };
    expect(() => parseConnections({ items: [{ ...source(1), serving }], next_after: null })).toThrow();
  }
  expect(() => parseConnections({ items: [{ ...source(1), serving: null }], next_after: null })).toThrow();
  expect(() => parseConnections({ items: [{ ...revoked, serving: paused.serving }], next_after: null })).toThrow();
});
test("API and trash pages cannot mix recoverable sources with revoked ones", () => {
  const revoked = { ...source(1), credential_state: "revoked", serving: null };
  const trashed = { ...source(2), serving: { revision: "1", state: "trashed", in_pool: false, draining: false } };
  const page = (row: unknown) => ({ items: [row], next_after: null });
  expect(parseConnections(page(revoked), undefined, "api").items).toEqual([revoked]);
  expect(parseConnections(page(trashed), undefined, "trash").items).toEqual([trashed]);
  expect(() => parseConnections(page(revoked), undefined, "trash")).toThrow();
  expect(() => parseConnections(page(trashed), undefined, "api")).toThrow();
});
test("proxy pages only accept stored, non-trashed connections with a binding", () => {
  const bound = { ...source(1), proxy_bound: true };
  const read = (row: unknown) => parseConnections({ items: [row], next_after: null }, undefined, "proxies");
  expect(read(bound).items).toEqual([bound]);
  for (const row of [source(1), { ...bound, credential_state: "revoked", serving: null },
    { ...bound, serving: { ...bound.serving, revision: "1", state: "trashed" } }]) expect(() => read(row)).toThrow();
});
test("only trashed sources may include a deletion time", () => {
  const trashed = { ...source(1), serving: { revision: "1", state: "trashed", in_pool: false, draining: true } };
  const read = (row: unknown) => parseConnections({ items: [row], next_after: null }).items[0];
  const trashed_at_ms = 1700000001234;
  expect(read(trashed).trashed_at_ms).toBeUndefined();
  expect(read({ ...trashed, trashed_at_ms }).trashed_at_ms).toBe(trashed_at_ms);
  expect(() => read({ ...source(1), trashed_at_ms })).toThrow();
  for (const invalid of [null, String(trashed_at_ms), 0, -1, 1.5, 253402300800000]) {
    expect(() => read({ ...trashed, trashed_at_ms: invalid })).toThrow();
  }
});
test("web connection metadata cannot turn declarations into verified models or expose endpoint credentials", () => {
  const row = { ...source(1), label: "Source", endpoint: "https://fixture.example/v1", declared_models: ["Alpha"] };
  const read = (change: Record<string, unknown>) => parseConnections({ items: [{ ...row, ...change }], next_after: null });
  expect(read({}).items).toEqual([row]);
  for (const change of [{ declared_models: undefined }, { endpoint: "https://fixture.example/v1?secret=key" },
    { endpoint: "https://user:password@fixture.example/v1" }, { endpoint: "http://192.0.2.1:8080/v1" },
    { declared_models: ["Alpha", "alpha"] }, { declared_models: ["model\n"] }]) {
    expect(() => read(change)).toThrow();
  }
});

test("verified, observed and reviewed models require strict order without sorting declarations", () => {
  const row = { ...source(1), endpoint: "https://fixture.example/v1", declared_models: ["z", "a"] };
  const read = (verified: unknown, observed: unknown) => parseConnections({
    items: [{ ...row, verified_models: verified, observed_catalog: { models: observed, revision: "1" } }],
    next_after: null,
  });
  const review = (models: unknown) => parseDesktopPoolPreview({
    operation_id: source(2).id, source_id: row.id, source_label: "Source", device_label: "Desktop",
    action: "include", models, applied: false,
  }, source(2).id);
  const max = Array.from({ length: 128 }, (_, i) => `model-${String(i).padStart(3, "0")}`);
  const [valid] = read(["A", "a"], max).items;
  expect(valid.declared_models).toEqual(["z", "a"]);
  expect(valid.verified_models).toEqual(["A", "a"]);
  expect(valid.observed_catalog?.models).toEqual(max);
  expect(read([], []).items[0].observed_catalog?.models).toEqual([]);
  expect(review(max).models).toEqual(max);
  expect(review(["A", "a"]).models).toEqual(["A", "a"]);
  expect(() => review([])).toThrow();
  for (const invalid of [null, [1], ["model\n"], ["z", "a"], ["a", "a"], [...max, "z"]]) {
    expect(() => read(invalid, [])).toThrow();
    expect(() => read([], invalid)).toThrow();
    expect(() => review(invalid)).toThrow();
  }
});

test("Hosted IDs preserve exact names and lengths; native checks only accept bare IDs", () => {
  for (const model of ["Fixture/Model:v2.1", "A".repeat(128)]) {
    expect(parseCatalogIdentity({ model, publisher: null }).model).toBe(model);
    expect(validDeclaredModel(model, "responses")).toBe(true);
  }
  for (const model of ["", "A".repeat(129), "/model", " model", "model\n", "модель"]) {
    expect(() => parseCatalogIdentity({ model, publisher: null })).toThrow("Invalid catalog response");
    expect(validDeclaredModel(model, "responses")).toBe(false);
  }
  for (const wire of ["messages", "gemini"] as const) {
    expect(validDeclaredModel("Fixture-v2.1", wire)).toBe(true);
    expect(validDeclaredModel("Fixture/Model", wire)).toBe(false);
    expect(validDeclaredModel("Fixture:v2.1", wire)).toBe(false);
  }
});

test("native sources use exact endpoints and model IDs without a resource prefix", () => {
  for (const [path, protocol] of [["/v1/messages", "messages"], ["/v1beta", "gemini"]] as const) {
    const endpoint = `https://fixture.example${path}`;
    const normalized = qualifiedSourceEndpoint(`${endpoint}/`);
    expect(normalized).toBe(endpoint);
    expect(qualifiedSourceWire(normalized!)).toBe(protocol);
    expect(validDeclaredModel("fixture-model", protocol)).toBe(true);
    expect(validDeclaredModel("models/fixture-model", protocol)).toBe(false);
    expect(qualifiedSourceEndpoint(`${endpoint}?key=synthetic`)).toBeNull();
    expect(qualifiedSourceEndpoint(`${endpoint}/models`)).toBeNull();
  }
});

test("catalog changes and a failed refresh do not alter verification or invent an empty list", () => {
  const endpoint = "https://fixture.example/v1", observed_at_ms = 1700000001234;
  const row = { ...source(1), endpoint, declared_models: [] };
  const read = (change: Record<string, unknown>) => parseConnections({
    items: [{ ...row, ...change }], next_after: null,
  }).items[0];
  const changes = { at_ms: observed_at_ms - 1, added: ["new"], removed: ["old"] };
  const snapshot = { revision: "2", models: ["new"], observed_at_ms, changes };
  const failed = read({ observed_catalog: snapshot, catalog_refresh_failed: true });
  expect(failed.observed_catalog).toEqual(snapshot);
  expect(failed.verified_models).toEqual(row.verified_models);
  expect(failed.catalog_refresh_failed).toBe(true);
  expect(read({ catalog_refresh_failed: true }).observed_catalog).toBeUndefined();
  expect(read({ observed_catalog: { revision: "1", models: [], observed_at_ms } }).observed_catalog?.models).toEqual([]);
  expect(() => read({ catalog_refresh_failed: false })).toThrow();
  expect(() => read({ serving: { ...row.serving, revision: "1", state: "paused" }, catalog_refresh_failed: true })).toThrow();
  for (const bad of [{ at_ms: observed_at_ms + 1 }, { added: ["unknown"] }, { removed: ["new"] },
    { added: [], removed: [] }, { removed: ["z", "a"] }]) {
    expect(() => read({ observed_catalog: { ...snapshot, changes: { ...changes, ...bad } } })).toThrow();
  }
});
