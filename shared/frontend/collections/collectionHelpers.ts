export function toggle(selectedIds: readonly string[], idToToggle: string): string[] {
  return selectedIds.includes(idToToggle)
    ? selectedIds.filter((selectedId) => selectedId !== idToToggle)
    : [...selectedIds, idToToggle];
}

export function idsInScope(ids: readonly string[], scope: ReadonlySet<string>): string[] {
  return rowsInScope(ids, scope, id => id);
}

export function rowsInScope<T>(rows: readonly T[], scope: ReadonlySet<string>, key: (row: T) => string): T[] {
  return scope.size ? rows.filter(row => scope.has(key(row))) : [];
}

export function retainSelectedIds<T extends { id: string }>(
  selected: string[],
  rows: readonly T[],
  key: (row: T) => string = (row) => row.id,
): string[] {
  if (!selected.length) return selected;
  const retained = idsInScope(selected, new Set(rows.map(key)));
  return retained.length === selected.length ? selected : retained;
}

export function countInScope<T>(rows: readonly T[], scope: ReadonlySet<string>, key: (row: T) => string): number {
  if (!scope.size) return 0;
  let count = 0;
  for (const row of rows) if (scope.has(key(row))) count++;
  return count;
}

export function selectionState(visibleCount: number, checkedCount: number) {
  return {
    checked: visibleCount > 0 && checkedCount === visibleCount,
    mixed: checkedCount > 0 && checkedCount < visibleCount,
  };
}

export function setSelectionInScope(selection: string[], scope: readonly string[], checked: boolean): string[] {
  if (!scope.length) return selection;
  const next = new Set(selection);
  for (const id of scope) {
    if (checked) next.add(id);
    else next.delete(id);
  }
  return [...next];
}

export function compareStableText(left: string, right: string) {
  return left === right ? 0 : left < right ? -1 : 1;
}

export function createQueryMatcher(query: string, locale?: string) {
  const normalized = query.trim().toLocaleLowerCase(locale);
  if (!normalized) return null;
  const matches = (value: string) => value.toLocaleLowerCase(locale).includes(normalized);
  return (...values: Array<string | readonly string[] | null | undefined>) =>
    values.some((value) => typeof value === "string" ? matches(value) : value?.some(matches) ?? false);
}
