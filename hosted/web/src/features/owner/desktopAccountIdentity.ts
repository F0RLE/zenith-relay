import { record } from "./zenithBundle";
import type { PreviewSignInMethod } from "./previewAccounts";

const fixedClients = { codex: "app_EMoamEEZ73f0CkXaXp7hrann", excel_bps: "app_fnr0pYvVwwFDocDumLG3H2Bp" };
const encoder = new TextEncoder();
let pageKey: Promise<CryptoKey> | undefined;

type Registration = { issuer: string; clientId: string; subject: string; hostId: string; scopes: string[]; earliestRefreshAtMs?: number | null };
const registrationFields = new Set(["issuer", "clientId", "subject", "hostId", "scopes", "earliestRefreshAtMs", "requiresReauthentication"]);
const boundedText = (v: unknown): v is string =>
  typeof v === "string" && !!v && encoder.encode(v).length <= 256 && !/\p{Cc}/u.test(v);

function registration(value: unknown): Registration | undefined {
  const r = record(value);
  if (!r || !Object.keys(r).every(key => registrationFields.has(key)) || r.issuer !== "https://auth.openai.com" ||
    typeof r.clientId !== "string" || !/^[\w-]{1,256}$/u.test(r.clientId) || Object.values(fixedClients).includes(r.clientId) ||
    r.clientId === "dynamic_agent_client" || !boundedText(r.subject) || !boundedText(r.hostId) ||
    !Array.isArray(r.scopes) || r.scopes.length > 64 || !r.scopes.every(s => boundedText(s) && !/\s/u.test(s)) ||
    (r.earliestRefreshAtMs != null && !(typeof r.earliestRefreshAtMs === "number" && Number.isSafeInteger(r.earliestRefreshAtMs) && r.earliestRefreshAtMs >= 0)) ||
    ("requiresReauthentication" in r && typeof r.requiresReauthentication !== "boolean")) return;
  return r as Registration;
}

function identifier(value: unknown): value is string {
  return typeof value === "string" && /^[a-zA-Z0-9_.:-]{1,256}$/u.test(value);
}

export async function desktopAccountIdentity(row: Record<string, unknown>, auth: Record<string, unknown>, method: PreviewSignInMethod) {
  if (!globalThis.crypto?.subtle) return null;
  let parts: string[];
  if (method === "siwc") {
    const r = registration(row.siwc ?? auth.siwc);
    if (!r) return null;
    parts = [r.issuer, r.clientId, r.subject];
  } else {
    const id = record(row.identity);
    if (!id || !identifier(id.userId) || !identifier(id.accountId)) return null;
    parts = [fixedClients[method], id.userId, id.accountId];
  }
  // Preview identities are hints scoped to this page, never credentials or server identifiers.
  const key = await (pageKey ??= crypto.subtle.generateKey({ name: "HMAC", hash: "SHA-256" }, false, ["sign"]));
  const bytes = encoder.encode(JSON.stringify(["openai", method, ...parts]));
  const tag = await crypto.subtle.sign("HMAC", key, bytes);
  return Array.from(new Uint8Array(tag), value => value.toString(16).padStart(2, "0")).join("");
}

export function matchesDesktopClient(row: Record<string, unknown>, auth: Record<string, unknown>, method: PreviewSignInMethod) {
  const token = (field: string) => typeof auth[field] === "string" && !!auth[field].trim();
  const access = token("accessToken");
  const refresh = token("refreshToken") && auth.refreshToken !== "__missing_refresh_token__";
  const r = registration(row.siwc ?? auth.siwc);
  if (method === "siwc") {
    if (!r || !access && !(token("idToken") && !refresh && !r.scopes.some(s => ["offline_access", "chatgpt.tokens.use.direct"].includes(s)))) return false;
  } else if ("siwc" in row || "siwc" in auth || !(access || refresh)) return false;
  const clientId = method === "siwc" ? r?.clientId : fixedClients[method];
  for (const container of [row, auth]) {
    if ("siwc" in container) {
      const other = registration(container.siwc);
      if (!other || !r || r.clientId !== other.clientId || r.hostId !== other.hostId || r.subject !== other.subject ||
        (r.earliestRefreshAtMs ?? null) !== (other.earliestRefreshAtMs ?? null) || r.scopes.length !== other.scopes.length ||
        !r.scopes.every((s, i) => s === other.scopes[i])) return false;
    }
    if (method === "siwc" && ("basis_points_headers" in container || "basisPointsHeaders" in container)) return false;
    for (const source of [container, record(container.oauth), record(container.oauth_client), record(container.oauthClient)]) {
      if (!source) continue;
      for (const field of ["client_id", "clientId", "oauth_client_id", "oauthClientId"]) {
        if (field in source && source[field] !== clientId) return false;
      }
      for (const field of ["oauth_client_kind", "oauthClientKind", "oauth_client"]) {
        if (field === "oauth_client" && record(source[field])) continue;
        if (field in source && (source[field] === "excel" ? "excel_bps" : source[field]) !== method) return false;
      }
    }
  }
  return true;
}
