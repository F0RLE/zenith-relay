import { control, csrfText, record, uuidText } from "./control";
import { parseNonnegativeI64 } from "./wireDecimal";

export type NamedCustomerMethod = "google" | "telegram";
export type CustomerProofMethod = NamedCustomerMethod | "oidc";
export type CustomerLoginMethod = { id: string; kind: NamedCustomerMethod | "email" | "oidc" };

export function namedCustomerMethod(id: unknown): id is NamedCustomerMethod {
  return id === "google" || id === "telegram";
}

function customerProofMethod(value: unknown): value is CustomerProofMethod {
  return value === "oidc" || namedCustomerMethod(value);
}

export function customerMethodName(method: NamedCustomerMethod) {
  return method === "google" ? "Google" : "Telegram";
}

export async function beginCustomer(id: string, reviewOnly: boolean, invite?: string, openKeys = false) {
  const query = new URLSearchParams();
  if (reviewOnly) query.set("purpose", "review");
  else {
    if (invite && uuidText.test(invite)) query.set("ref", invite);
    if (openKeys) query.set("next", "keys");
  }
  await startCustomerProof(id, query.size ? `?${query}` : "");
}

export function beginCustomerLink(id: string, csrf: string) {
  return startCustomerProof(id, "?purpose=link", { "X-Relay-CSRF": csrf });
}

async function startCustomerProof(id: string, query: string, headers?: HeadersInit) {
  if (!namedCustomerMethod(id) && !uuidText.test(id)) throw new Error("Invalid login method");
  const data = await control(`auth/customer/${id}/begin${query}`, { method: "POST", ...(headers && { headers }) });
  if (typeof data.authorization_url !== "string") throw new Error("Invalid authorization URL");
  const u = new URL(data.authorization_url);
  if (u.username || u.password || u.hash || (u.protocol !== "https:" && !(location.protocol === "http:"
    && u.protocol === "http:" && (/^127(?:\.\d{1,3}){3}$/.test(u.hostname) || u.hostname === "[::1]")))) throw new Error("Invalid authorization origin");
  location.assign(u.href);
}

export async function readCustomerLoginMethods(signal: AbortSignal, confirmation?: string) {
  const query = confirmation ? `?confirmation=${validatedConfirmation(confirmation)}` : "";
  const { linked, recent_login, pending } = await control(`account/login-methods${query}`, { signal });
  if (!Array.isArray(linked) || linked.length > 3 || new Set(linked).size !== linked.length
    || !linked.every(customerProofMethod) || typeof recent_login !== "boolean"
    || (pending !== null && (!confirmation || !customerProofMethod(pending))))
    throw new Error("Invalid linked methods");
  return { linked, recentLogin: recent_login, pending };
}

function validatedConfirmation(id: string) {
  if (!uuidText.test(id)) throw new Error("Invalid link confirmation");
  return id;
}

export async function finishCustomerLink(csrf: string, confirmation: string, expected: CustomerProofMethod) {
  const { linked } = await control(`account/login-methods/finish?confirmation=${validatedConfirmation(confirmation)}`,
    { method: "POST", headers: { "X-Relay-CSRF": csrf } });
  if (linked !== expected) throw new Error("Invalid linked method");
}

export function normalizeDisplayName(raw: string): string | null | undefined {
  if (/[\p{Cc}\p{Bidi_Control}\u2028\u2029]/u.test(raw)) return undefined;
  const name = raw.replace(/^\p{White_Space}+|\p{White_Space}+$/gu, "");
  return [...name].length <= 64 ? name || null : undefined;
}

function readDisplayName(value: unknown): string | null {
  if (value === null) return null;
  if (typeof value !== "string" || normalizeDisplayName(value) !== value)
    throw new Error("Invalid display name");
  return value;
}

function passwordResetUrl(value: unknown) {
  if (value == null) return null;
  if (typeof value !== "string" || !value.startsWith("https://") || value.length > 2048 || /[\\\s\p{Cc}]/u.test(value))
    throw new Error("Invalid password reset URL");
  const url = new URL(value);
  if (!url.hostname || url.username || url.password || value.includes("?") || value.includes("#")
    || url.origin === location.origin) throw new Error("Invalid password reset URL");
  return url.href;
}

export async function updateCustomerDisplayName(csrf: string, name: string | null) {
  const data = await control("account/profile", {
    method: "PATCH", headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf },
    body: JSON.stringify({ display_name: name ?? "" }),
  });
  return readDisplayName(data.display_name);
}

export async function readCustomer(signal: AbortSignal) {
  const data = await control("account", { signal: AbortSignal.any([signal, AbortSignal.timeout(10000)]) });
  const amount = (v: unknown) => {
    const parsed = parseNonnegativeI64(v);
    if (parsed === null) throw new Error("Invalid wallet amount");
    return parsed;
  };
  if (typeof data.workspace_id !== "string" || !uuidText.test(data.workspace_id) || typeof data.csrf_token !== "string"
    || !csrfText.test(data.csrf_token) || !record(data.wallet) || data.wallet.currency !== "USD" || data.wallet.precision !== 6)
    throw new Error("Invalid customer account");
  if (data.service_mode !== undefined && data.service_mode !== "qualification" && data.service_mode !== "maintenance")
    throw new Error("Invalid customer service mode");
  const reserved = amount(data.wallet.reserved_micro_usd), inference = amount(data.wallet.inference_reserved_micro_usd);
  const refund = amount(data.wallet.refund_reserved_micro_usd);
  if (inference + refund !== reserved) throw new Error("Invalid reserve breakdown");
  return { workspaceId: data.workspace_id, csrf: data.csrf_token, available: amount(data.wallet.available_micro_usd),
    reserved, inference, refund, paused: data.service_mode === "maintenance",
    ownerSessionActive: data.owner_session_active === true,
    displayName: readDisplayName(data.display_name ?? null), passwordResetUrl: passwordResetUrl(data.password_reset_url) };
}

export type CustomerAccount = Awaited<ReturnType<typeof readCustomer>>;

export async function logoutCustomer(csrf: string) {
  const data = await control("auth/customer/logout", { method: "POST", headers: { "X-Relay-CSRF": csrf } });
  if (data.signed_out !== true) throw new Error("Logout not acknowledged");
}
