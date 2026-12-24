import type { ProxyPoolEntry } from "@shared/proxies/proxy";
import type { ProxyLoad } from "@/api/connections/savedProxies";

// Safe summaries only: proxy authentication never belongs to a browser snapshot.
export type OwnerProxy = Pick<ProxyPoolEntry, "id" | "label" | "endpoint" | "assignedAccountIds"> & {
  createdAtMs?: number;
  hasAuthentication?: boolean;
  sourceCount?: number;
  load?: ProxyLoad;
};

// Display and export only the endpoint. The server validates imports.
const hostPort = String.raw`(?:\[[^\]]+\]|[^:/@]+):[0-9]+`;
const isEndpoint = new RegExp(`^${hostPort}/?$`);
const hostFirst = new RegExp(`^(${hostPort})[:@]([^:]+:.+)$`);
const credentialsFirst = new RegExp(`^([^:]+:.+):(${hostPort})$`);
const safeHost = /^(?:[a-z0-9._-]+|\[[a-f0-9:]+\])$/;

function normalizeAuthority(value: string) {
  if (isEndpoint.test(value.slice(value.lastIndexOf("@") + 1))) return value;
  const leading = hostFirst.exec(value);
  if (leading) return `${leading[2]}@${leading[1]}`;
  const trailing = credentialsFirst.exec(value);
  return trailing ? `${trailing[1]}@${trailing[2]}` : value;
}

export function safeProxyEndpoint(value: string): string | null {
  const input = value.trim();
  if (!input || /\p{Cc}/u.test(input) || new TextEncoder().encode(input).length > 2048) return null;
  const separator = input.indexOf("://");
  const scheme = separator < 0 ? "http" : input.slice(0, separator).toLowerCase();
  if (scheme !== "http" && scheme !== "https") return null;
  try {
    const url = new URL(`${scheme}://${normalizeAuthority(separator < 0 ? input : input.slice(separator + 3))}`);
    if (!safeHost.test(url.hostname) || !url.port || url.port === "0" || url.pathname !== "/" ||
        url.href.includes("?") || url.href.includes("#")) return null;
    return `${url.protocol}//${url.host}`;
  } catch { return null; }
}

export function exportProxyAddresses(entries: readonly Pick<OwnerProxy, "endpoint">[]) {
  const endpoints = entries.flatMap(({ endpoint }) => {
    const safe = safeProxyEndpoint(endpoint);
    return safe ? [safe] : [];
  });
  return { count: endpoints.length, text: endpoints.length ? `${endpoints.join("\n")}\n` : "" };
}
