type PendingValues<T> = Readonly<Record<string, T>>;
type Compare<T> = (pending: T, observed: T) => boolean;

const sameValue = <T>(left: T, right: T) => left === right;

export function rememberPendingValues<T>(pending: PendingValues<T>, ids: readonly string[], value: T) {
  return ids.length ? { ...pending, ...Object.fromEntries(ids.map(id => [id, value])) } : pending;
}

function prunePendingValues<T>(
  pending: PendingValues<T>,
  ids: readonly string[],
  remove: (id: string, value: T) => boolean,
) {
  let next: Record<string, T> | undefined;
  for (const id of ids) {
    if (!Object.hasOwn(pending, id)) continue;
    const value = pending[id];
    if (value === undefined || !remove(id, value)) continue;
    next ??= { ...pending };
    delete next[id];
  }
  return next ?? pending;
}

/** Do not clear a different value selected after the submitted one. */
export function clearPendingValues<T>(
  pending: PendingValues<T>,
  ids: readonly string[],
  submitted: T,
  matches: Compare<T> = sameValue,
) {
  return prunePendingValues(pending, ids, (_id, value) => matches(value, submitted));
}

/** A present row can withhold confirmation while its save is still in flight. */
export function reconcilePendingValues<T, Row extends { id: string }>(
  pending: PendingValues<T>,
  rows: readonly Row[],
  readSaved: (row: Row) => T | undefined,
  { dropMissing = false, matches = sameValue }: { dropMissing?: boolean; matches?: Compare<T> } = {},
) {
  const ids = Object.keys(pending);
  if (!ids.length) return pending;
  const byId = new Map(rows.map(row => [row.id, row]));
  return prunePendingValues(pending, ids, (id, value) => {
    const row = byId.get(id);
    if (!row) return dropMissing;
    const saved = readSaved(row);
    return saved !== undefined && matches(value, saved);
  });
}
