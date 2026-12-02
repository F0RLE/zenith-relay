export function toggle(selectedIds: readonly string[], idToToggle: string): string[] {
  return selectedIds.includes(idToToggle)
    ? selectedIds.filter((selectedId) => selectedId !== idToToggle)
    : [...selectedIds, idToToggle];
}

export function compareStableText(left: string, right: string) {
  return left === right ? 0 : left < right ? -1 : 1;
}

export function createQueryMatcher(query: string) {
  const normalized = query.trim().toLocaleLowerCase();
  if (!normalized) return null;
  const matches = (value: string) => value.toLocaleLowerCase().includes(normalized);
  return (...values: Array<string | readonly string[] | null | undefined>) =>
    values.some((value) => typeof value === "string" ? matches(value) : value?.some(matches) ?? false);
}
