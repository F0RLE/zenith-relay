import type { OwnerConnection } from "./model";
import { bundleError, bundleVersion, proxyUrl, readAccountJson, record } from "./zenithBundle";
import { desktopAccountIdentity, matchesDesktopClient } from "./desktopAccountIdentity";

export const previewSignInMethods = {
  codex: { label: "Codex", route: "Codex" },
  siwc: { label: "ChatGPT (SIWC)", route: "SIWC" },
  excel_bps: { label: "Excel / Basis Points", route: "Excel / BPS" },
} as const;

export type PreviewSignInMethod = keyof typeof previewSignInMethods;
export type PreviewAccountMethod = { method: PreviewSignInMethod; desktopIdentity?: string | null };
export type PreviewAccount = PreviewAccountMethod & { name: string; linkedMethods?: PreviewAccountMethod[] };
export const previewSignInMethodIds = Object.keys(previewSignInMethods) as PreviewSignInMethod[];

export function isPreviewSignInMethod(value: unknown): value is PreviewSignInMethod {
  return typeof value === "string" && Object.hasOwn(previewSignInMethods, value);
}

export function previewMethodForRoute(route: string | null | undefined) {
  return previewSignInMethodIds.find(method => previewSignInMethods[method].route === route);
}

export function makePreviewAccount({ name, method, desktopIdentity, linkedMethods }: PreviewAccount, models: string[]): OwnerConnection {
  return {
    id: crypto.randomUUID(), name, models, kind: "account", family: "common.account",
    ...(desktopIdentity !== undefined && { desktopIdentity }),
    ...(linkedMethods && { previewMethods: linkedMethods }),
    inPool: false, paused: false, trashed: false,
    account: {
      route: previewSignInMethods[method].route, plan: null, quota: { primary: null, secondary: null },
      quotaStatus: "pending", subscriptionUntilMs: null, apiEquivalent: null, quotaWindowUsage: null,
      purchaseCostMicroUsd: null,
    },
  };
}

const format = "relay-preview-accounts";
export const previewAccountImportLimit = 4 * 1024 * 1024;
export const previewAccountImportMaxItems = 256;
const encoder = new TextEncoder();
export const previewAccountExample = JSON.stringify({
  format,
  accounts: [
    { name: "Example Codex", method: "codex" },
    { name: "Example SIWC", method: "siwc" },
  ] satisfies PreviewAccount[],
}, null, 2);

function hasFields(value: Record<string, unknown>, first: string, second: string) {
  return Object.keys(value).length === 2 && Object.hasOwn(value, first) && Object.hasOwn(value, second);
}

const desktopClientFields = [
  "oauth_client_kind", "oauthClientKind", "client_id", "clientId", "oauth_client_id", "oauthClientId",
  "oauth_client", "oauthClient", "oauth", "siwc", "basis_points_headers", "basisPointsHeaders",
];

function maskDesktopName(name: string) {
  const at = name.indexOf("@");
  if (at < 0) return name;
  const domain = name.slice(at + 1);
  const initial = (text: string) => String.fromCodePoint(text.codePointAt(0) ?? 42);
  const suffix = domain.match(/\.[a-z]{2,24}$/i)?.[0] ?? "";
  return `${initial(name.slice(0, at))}***@${initial(domain)}***${suffix}`;
}

function desktopLabel(name: string, row: Record<string, unknown>, auth: Record<string, unknown>, proxies: unknown[]) {
  const label = maskDesktopName(name);
  const id = record(row.identity);
  const proxy = typeof row.proxyIndex === "number" ? proxyUrl(proxies[row.proxyIndex]) : undefined;
  const sensitive = [auth.accessToken, auth.refreshToken, auth.idToken, id?.email, id?.userId, id?.accountId,
    row.password, row["2fa"], row.phone, proxy?.username, proxy?.password];
  return sensitive.some(s => typeof s === "string" && s.length >= 4 && label.includes(s)) ? "•••" : label;
}

async function previewAccountRow(value: unknown, desktopVersion: 1 | 2 | undefined, proxies: unknown[]): Promise<PreviewAccount | undefined> {
  const row = record(value);
  if (!row || typeof row.name !== "string") return;
  const name = row.name.trim();
  if (!name || /\p{Cc}/u.test(name)) return;
  if (desktopVersion === undefined) {
    if (hasFields(row, "name", "method") && isPreviewSignInMethod(row.method) && name.length <= 80)
      return { name, method: row.method };
    return;
  }
  const auth = record(row.auth);
  if (row.provider !== "openai" || auth?.type !== "oauth" || encoder.encode(name).length > 512) return;
  let method = row.oauth_client_kind === "excel" ? "excel_bps" : row.oauth_client_kind;
  // The original v1 exporter predated the client field and only exported Codex.
  if (desktopVersion === 1 && !desktopClientFields.some(field => Object.hasOwn(row, field) || Object.hasOwn(auth, field)))
    method = "codex";
  if (!isPreviewSignInMethod(method) || !matchesDesktopClient(row, auth, method)) return;
  return { name: desktopLabel(name, row, auth, proxies), method, desktopIdentity: await desktopAccountIdentity(row, auth, method) };
}

type PreviewAccountParseError = "invalid" | "tooLarge" | "version" | "proxy" | "routes";
export async function parsePreviewAccounts(content: string):
  Promise<{ accounts: PreviewAccount[]; desktop?: true } | { error: PreviewAccountParseError }> {
  if (content.length > previewAccountImportLimit || encoder.encode(content).length > previewAccountImportLimit)
    return { error: "tooLarge" };
  try {
    const value = record(readAccountJson(content.trim()));
    if (!value || !Array.isArray(value.accounts) || !value.accounts.length) return { error: "invalid" };
    const desktop = typeof value.format === "string" && value.format.toLowerCase() === "zenith";
    let desktopVersion: 1 | 2 | undefined;
    if (value.accounts.length > previewAccountImportMaxItems) return { error: "tooLarge" };
    if (desktop) {
      desktopVersion = bundleVersion(value.version);
      if (!desktopVersion) return { error: "version" };
      const error = bundleError(value, value.accounts, desktopVersion);
      if (error) return { error };
    } else if (value.format !== format || !hasFields(value, "format", "accounts")) return { error: "invalid" };
    const proxies = desktopVersion === 2 && Array.isArray(value.proxies) ? value.proxies : [];
    const accounts = await Promise.all(value.accounts.map(row => previewAccountRow(row, desktopVersion, proxies)));
    if (!accounts.every((account): account is PreviewAccount => !!account)) return { error: "invalid" };
    if (!desktop) return { accounts };
    const grouped = new Map<number, PreviewAccount>();
    const linked = new Set<number>();
    // bundleError checked the indices. Only explicit file links group rows, never a display name.
    for (const route of (value.routes ?? []) as { members: number[]; selected: number }[]) {
      const methods = route.members.map(index => {
        const { method, desktopIdentity } = accounts[index]!;
        return { method, desktopIdentity: desktopIdentity ?? null };
      });
      if (new Set(methods.map(({ method }) => method)).size !== methods.length) return { error: "routes" };
      grouped.set(Math.min(...route.members), { ...accounts[route.selected]!, linkedMethods: methods });
      for (const index of route.members) linked.add(index);
    }
    return { desktop: true, accounts: accounts.flatMap((account, index) => {
      const group = grouped.get(index);
      return group ? [group] : linked.has(index) ? [] : [account];
    }) };
  } catch {
    return { error: "invalid" };
  }
}

function accountKey(row: { name: string; desktopIdentity?: string | null }, route: string) {
  return row.desktopIdentity === undefined ? JSON.stringify(["demo", row.name.normalize("NFKC").trim().toLowerCase(), route]) : row.desktopIdentity;
}

export function previewImportRows(accounts: readonly PreviewAccount[], existing: readonly OwnerConnection[]) {
  const known = new Set(existing.flatMap(item =>
    item.kind === "account" && item.account?.route
      ? item.previewMethods?.map(method => accountKey({ ...method, name: item.name }, previewSignInMethods[method.method].route))
        ?? [accountKey(item, item.account.route)]
      : []));
  return accounts.map(account => {
    const keys = (account.linkedMethods ?? [account])
      .map(method => accountKey({ ...method, name: account.name }, previewSignInMethods[method.method].route));
    const duplicate = keys.some(key => key !== null && known.has(key));
    if (!duplicate) for (const key of keys) known.add(key);
    return { account, duplicate };
  });
}
