export type ApplicationItem = { id: string; label: string; icon: string };
export const shortcutLimit = 3;

export function applicationNavigation(items: readonly ApplicationItem[], saved: unknown) {
  if (items.length <= shortcutLimit) return { overflow: false, pinned: items };
  if (!Array.isArray(saved)) return { overflow: true, pinned: items.slice(0, shortcutLimit) };
  const available = new Map(items.map(item => [item.id, item]));
  const pinned = [...new Set(saved)].flatMap(id => available.get(id) ?? []).slice(0, shortcutLimit);
  return { overflow: true, pinned };
}

function normalize(text: string) {
  return text.toLowerCase().replace(/[\s._-]/g, "");
}

export function applicationPage(items: readonly ApplicationItem[], pinned: readonly ApplicationItem[], query: string, page: number) {
  const search = normalize(query);
  const shortcuts = search ? [] : pinned;
  const rest = items.filter(item => !shortcuts.some(pin => pin.id === item.id)
    && (normalize(item.label).includes(search) || normalize(item.id).includes(search)))
    .sort((a, b) => a.label.localeCompare(b.label));
  const size = 12 - shortcuts.length;
  const pages = Math.max(1, Math.ceil(rest.length / size));
  const index = Math.min(page, pages - 1);
  return { shortcuts, results: rest.slice(index * size, (index + 1) * size), total: rest.length, index, pages, searching: Boolean(search) };
}
