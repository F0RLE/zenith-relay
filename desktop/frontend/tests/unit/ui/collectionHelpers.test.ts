import { expect, test } from "bun:test";
import { countInScope, createQueryMatcher, idsInScope, retainSelectedIds, rowsInScope, selectionState, setSelectionInScope, toggle } from "@shared/collections/collectionHelpers";

test("toggling an ID preserves the order of other IDs and does not mutate the input", () => {
  const selected = Object.freeze(["a", "b"]);
  expect(toggle(selected, "c")).toEqual(["a", "b", "c"]);
  expect(toggle(selected, "a")).toEqual(["b"]);
  expect(toggle(["a", "b", "a"], "a")).toEqual(["b"]);
  expect(selected).toEqual(["a", "b"]);
});

test("intersecting selection with inventory drops missing IDs and preserves input order", () => {
  expect(idsInScope(["b", "removed", "a"], new Set(["a", "b", "new"]))).toEqual(["b", "a"]);
  expect(idsInScope(["b"], new Set())).toEqual([]);
});

test("selected rows follow list order and keep equal IDs for different member kinds separate", () => {
  const account = { kind: "account", id: "same" };
  const source = { kind: "source", id: "same" };
  const another = { kind: "source", id: "other" };
  const scope = new Set(["source:other", "source:same", "account:missing"]);
  expect(rowsInScope([account, source, another], scope, row => `${row.kind}:${row.id}`)).toEqual([source, another]);
});

test("pruning selection keeps the same array when no IDs disappeared", () => {
  const selected = ["b", "a"];
  const inventory = [{ id: "a" }, { id: "c" }, { id: "b" }];
  expect(retainSelectedIds(selected, inventory)).toBe(selected);
  expect(retainSelectedIds(selected, inventory.slice(0, 2))).toEqual(["a"]);
  expect(retainSelectedIds(selected, [])).toEqual([]);
  expect(selected).toEqual(["b", "a"]);
});

test("the visible checkbox is mixed only when some visible IDs are checked", () => {
  expect(selectionState(0, 0)).toEqual({ checked: false, mixed: false });
  expect(selectionState(3, 0)).toEqual({ checked: false, mixed: false });
  expect(selectionState(3, 1)).toEqual({ checked: false, mixed: true });
  expect(selectionState(3, 3)).toEqual({ checked: true, mixed: false });
});

test("counting checked rows ignores selected IDs outside the visible list", () => {
  const visible = [{ id: "a" }, { id: "b" }];
  const key = ({ id }: { id: string }) => id;
  expect(countInScope(visible, new Set(["b", "hidden"]), key)).toBe(1);
  expect(countInScope(visible, new Set(), key)).toBe(0);
  expect(countInScope([], new Set(["b"]), key)).toBe(0);
});

test("setting visible IDs preserves hidden selection and does not duplicate checked IDs", () => {
  const previous = ["hidden", "b"];
  const visible = Object.freeze(["a", "b", "a"]);
  const selected = setSelectionInScope(previous, visible, true);
  expect(selected).toEqual(["hidden", "b", "a"]);
  expect(setSelectionInScope(selected, visible, false)).toEqual(["hidden"]);
  expect(setSelectionInScope(previous, [], false)).toBe(previous);
  expect(setSelectionInScope(previous, [], true)).toBe(previous);
  expect(previous).toEqual(["hidden", "b"]);
});

test("query matching trims the input and uses the supplied locale for both sides", () => {
  expect(createQueryMatcher("   ", "tr")).toBeNull();
  const matches = createQueryMatcher("  İ  ", "tr")!;
  expect(matches(undefined, null, ["fixture"])).toBe(true);
  expect(matches("FIKSTURE")).toBe(false);
});
