import { withBoundTransfer } from "../boundTransfer";
import { control, isUuid, record } from "../control";

export type SavedProxy = { id: string; endpoint: string; label: string | null; sourceCount: number; load?: ProxyLoad };
export type ProxyLoad = { active: number; capacity: number; connect: number | null; up: number | null; down: number | null };
export type ProxyImportResult = { added: number; duplicates: number };
export const maxProxyImportRows = 200;
export const maxProxyImportBytes = 65536;
const endpoint = /^https?:\/\/(?:[a-z0-9._-]+|\[[a-f0-9:]+\]):[0-9]{1,5}$/;
const invalid = (): never => { throw new Error("Invalid saved proxy response"); };
const count = (v: unknown): v is number => typeof v === "number" && Number.isSafeInteger(v) && v >= 0;

function proxyLoad(v: unknown): ProxyLoad {
  const metric = (n: unknown) => n == null ? null : count(n) ? n : invalid();
  if (!record(v) || !count(v.active) || !count(v.capacity) || v.capacity > 128 || !v.capacity) return invalid();
  return { active: v.active, capacity: v.capacity, connect: metric(v.connect_ms), up: metric(v.up_bps), down: metric(v.down_bps) };
}

export async function readSavedProxies(signal?: AbortSignal) {
  const data = await control("admin/proxies", signal ? { signal } : undefined);
  if (!Array.isArray(data.items) || data.items.length > 1000) return invalid();
  const seen = new Set<string>();
  return data.items.map((v: unknown): SavedProxy => {
    if (!record(v) || !isUuid(v.id) || seen.has(v.id) || typeof v.endpoint !== "string"
      || v.endpoint.length > 300 || !endpoint.test(v.endpoint)
      || (v.label !== null && (typeof v.label !== "string" || v.label.length > 80 || /\p{Cc}/u.test(v.label)))
      || !count(v.source_count)) return invalid();
    seen.add(v.id);
    return { id: v.id, endpoint: v.endpoint, label: v.label, sourceCount: v.source_count,
      ...(v.load != null && { load: proxyLoad(v.load) }) };
  });
}

const command = (path: string, csrf: string, body: Record<string, unknown>) => control(`admin/proxies${path}`, {
  method: "POST", headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf },
  body: JSON.stringify(body),
});

export function importSavedProxies(csrf: string, text: string) {
  const operation = crypto.randomUUID();
  return withBoundTransfer(text, async (proof, upload): Promise<ProxyImportResult> => {
    const approval = await command("/import", csrf, { operation_id: operation, ...proof });
    if (approval.operation_id !== operation) return invalid();
    const { added, duplicates } = await control(`transfer/proxies/${operation}`, upload);
    if (!count(added) || !count(duplicates) || added + duplicates < 1 || added + duplicates > maxProxyImportRows) return invalid();
    return { added, duplicates };
  });
}

export async function changeSavedProxies(csrf: string, change: { action: "rename"; id: string; label: string }
  | { action: "remove"; ids: string[] }) {
  if ((await command("", csrf, change)).saved !== true) invalid();
}
