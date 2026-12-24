import { control, isUuid } from "./control";

const cursorPageSize = 32;

/** Reads pages whose cursor is the last row's ID, not a signed report cursor. */
export function parseIdCursorPage<T extends { id: string }>(
  rows: unknown,
  next: unknown,
  decode: (row: unknown) => T,
  invalidPage: string,
  invalidList = invalidPage,
) {
  if (!Array.isArray(rows) || rows.length > cursorPageSize || (next !== null && !isUuid(next)))
    throw new Error(invalidList);
  const items = rows.map(decode);
  if (new Set(items.map(item => item.id)).size !== items.length || (next !== null && next !== items.at(-1)?.id))
    throw new Error(invalidPage);
  return { items, next };
}

export type OperationPageFilter = { before: string } | { operation_id: string };

export async function readOperationCursorPage<T extends { id: string }>(
  resource: "key" | "payment",
  filter: OperationPageFilter | undefined,
  signal: AbortSignal | undefined,
  decode: (row: unknown) => T,
  operationId: (item: T) => string,
) {
  const query = filter ? "?" + new URLSearchParams(filter) : "";
  const data = await control(`${resource}s${query}`, signal ? { signal } : {});
  const invalidPage = `Invalid ${resource} page`;
  const page = parseIdCursorPage(data[resource === "key" ? "keys" : "items"], data.next_before,
    decode, invalidPage, `Invalid ${resource} list`);
  if (filter && "operation_id" in filter &&
      (page.items.length > 1 || page.items.some(item => operationId(item) !== filter.operation_id)))
    throw new Error(invalidPage);
  return page;
}
