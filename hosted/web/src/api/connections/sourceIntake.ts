import { withBoundTransfer } from "../boundTransfer";
import { control, isUuid } from "../control";
import { isNonnegativeI64 } from "../wireDecimal";

export function qualifiedSourceEndpoint(raw: string): string | null {
  const value = raw.trim().replace(/\/$/, "");
  if (!/^https?:\/\//i.test(value) || /[?#@\\\s]/u.test(value)) return null;
  try {
    const url = new URL(value);
    if (!["/v1", "/v1/chat/completions", "/v1/messages", "/v1beta", "/v1/interactions", "/v1beta/interactions"]
      .includes(url.pathname) || url.href.length > 256) return null;
    const hostname = url.hostname;
    const domain = hostname.includes(".") && hostname.split(".").every(part =>
      /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(part));
    if (url.protocol === "https:" && !url.port && domain && !/^[\d.]+$/.test(hostname)) return url.href;
    if (url.protocol === "http:" && url.port && url.port !== "0" &&
      (hostname === "[::1]" || /^127(?:\.\d{1,3}){3}$/.test(hostname))) return url.href;
  } catch { /* Keep the input unsubmitted. */ }
  return null;
}

export const validSourceKey = (value: string) => /^[!-~]{1,1024}$/.test(value);

export type SourceConfiguration = {
  revision: string;
  label: string;
  endpoint: string;
  proxied: boolean;
  proxyId: string | null;
  routeEditable: boolean;
};
export type SourceSave = {
  label: string;
  endpoint: string;
  key: string;
  proxy?: string | undefined;
  edit?: { source: string; expected_revision: string; route: "keep" | "direct" | "proxy" };
};

const configurationPath = (id: string) => {
  if (!isUuid(id)) throw new Error("Invalid source ID");
  return `admin/connections/${id}/configuration`;
};

export async function readSourceConfiguration(source: string, signal: AbortSignal): Promise<SourceConfiguration> {
  const data = await control(configurationPath(source), { signal });
  const { revision, label, endpoint, proxied, proxy_id: proxyId, route_editable: routeEditable } = data;
  if (data.source_id !== source || !isNonnegativeI64(revision)
    || typeof label !== "string" || !label.trim() || label.length > 80
    || typeof endpoint !== "string" || !qualifiedSourceEndpoint(endpoint)
    || typeof proxied !== "boolean" || !(proxyId === null || proxied && isUuid(proxyId))
    || typeof routeEditable !== "boolean") throw new Error("Invalid source configuration");
  return { revision, label, endpoint, proxied, proxyId, routeEditable };
}

export async function queueSourceCatalogRefresh(source: string, csrf: string) {
  if (!isUuid(source)) throw new Error("Invalid source ID");
  const data = await control(`admin/connections/${source}/catalog/refresh`, {
    method: "POST", headers: { "X-Relay-CSRF": csrf },
  });
  if (data.state !== "queued") throw new Error("Catalog refresh not acknowledged");
}

const receiptKey = (source?: string) => `relay:owner:web-source-save${source ? `:${source}` : ""}`;

export function pendingSourceSave(source?: string) {
  try {
    const operation = sessionStorage.getItem(receiptKey(source));
    if (isUuid(operation)) return operation;
  } catch { /* Storage can be disabled. */ }
  return undefined;
}

export function rememberSourceSave(operation?: string, source?: string) {
  try {
    if (operation) sessionStorage.setItem(receiptKey(source), operation);
    else sessionStorage.removeItem(receiptKey(source));
  } catch { /* Only the operation reference may survive a reload. */ }
}

function receiptState(data: Record<string, unknown>, operation: string, source?: string) {
  if (data.operation_id === operation) {
    if (data.state === "pending" || data.state === "not_saved" || data.state === "cancelled") return data.state;
    if (data.state === "saved" && isUuid(data.source_id) && (source === undefined || data.source_id === source))
      return data.state;
  }
  throw new Error("Invalid source save receipt");
}

export async function readSourceReceipt(operation: string, { source, cancelCsrf }: {
  source: string | undefined; cancelCsrf: string | undefined;
}) {
  if (!isUuid(operation)) throw new Error("Invalid source operation");
  return receiptState(await control(`admin/connections/intake/${operation}`, cancelCsrf === undefined ? undefined : {
    method: "DELETE", headers: { "X-Relay-CSRF": cancelCsrf },
  }), operation, source);
}

export async function saveApiSource(csrf: string, operation: string,
  { label, endpoint, key, proxy, edit }: SourceSave, onSending: () => void) {
  return withBoundTransfer(`${key}\n${proxy ?? ""}`, async (proof, upload) => {
    const input = edit ? { label, endpoint, expected_revision: edit.expected_revision, route: edit.route }
      : { label, endpoint, declared_models: [], proxied: proxy !== undefined };
    const approval = await control(edit ? configurationPath(edit.source) : "admin/connections/intake", {
      method: "POST", headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf },
      body: JSON.stringify({
        ...input, operation_id: operation,
        ...proof,
      }),
    });
    if (approval.state !== "approved" || approval.operation_id !== operation) throw new Error("Source approval not acknowledged");
    onSending();
    const state = receiptState(await control(`transfer/intake/${operation}`, upload), operation, edit?.source);
    if (state !== "saved") throw new Error("Source save not acknowledged");
  });
}
