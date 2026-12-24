/** Compare bounded, immutable transport data only, never JSX or event handlers.
 * A re-read can correct any field without changing the resource ID or revision. */
export function sameSnapshot(left: unknown, right: unknown, depth = 0): boolean {
  if (left === right) return true;
  if (depth >= 32 || !left || !right || typeof left !== "object" || typeof right !== "object") return false;
  if (Array.isArray(left)) {
    return Array.isArray(right) && left.length === right.length
      && left.every((item, index) => sameSnapshot(item, right[index], depth + 1));
  }
  if (Object.getPrototypeOf(left) !== Object.prototype || Object.getPrototypeOf(right) !== Object.prototype) return false;
  const keys = Object.keys(left);
  const before = left as Record<string, unknown>;
  const after = right as Record<string, unknown>;
  return keys.length === Object.keys(right).length
    && keys.every(key => Object.hasOwn(after, key) && sameSnapshot(before[key], after[key], depth + 1));
}

/** Only the named data fields come from a fresh transport snapshot.
 * Actions and all other props must still compare by identity, as in React.memo. */
export function sameRowProps<T extends object>(before: T, after: T, data: readonly (keyof T)[]) {
  const keys = Object.keys(before) as (keyof T)[];
  return keys.length === Object.keys(after).length && keys.every(key => Object.hasOwn(after, key)
    && (Object.is(before[key], after[key]) || (data.includes(key) && sameSnapshot(before[key], after[key]))));
}
