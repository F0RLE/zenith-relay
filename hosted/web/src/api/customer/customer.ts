import { ControlError, control, csrfText, isUuid, record } from "../control";
import { parseNonnegativeI64 } from "../wireDecimal";

export type NamedCustomerMethod = "google" | "telegram";
export type CustomerProofMethod = NamedCustomerMethod | "oidc" | "email";
export type CustomerLoginMethod = { id: string; kind: CustomerProofMethod; preview?: true };
export type LoginMethodScope = "customer" | "owner";
export const customerEmailCallbackPath = "/login/email";
export const customerTotpEmailPrefix = "totp.";

export function isCustomerEmailToken(token: string, totp = token.startsWith(customerTotpEmailPrefix)) {
  return totp ? token.startsWith(customerTotpEmailPrefix) && csrfText.test(token.slice(customerTotpEmailPrefix.length))
    : csrfText.test(token);
}

export function namedCustomerMethod(id: unknown): id is NamedCustomerMethod {
  return id === "google" || id === "telegram";
}

function customerProofMethod(value: unknown): value is CustomerProofMethod {
  return value === "oidc" || value === "email" || namedCustomerMethod(value);
}

export function customerMethodName(method: NamedCustomerMethod) {
  return method === "google" ? "Google" : "Telegram";
}

export function customerReferral(query: URLSearchParams) {
  const ref = query.get("ref")?.toLowerCase();
  return isUuid(ref) ? ref : undefined;
}

type SignInIntent = {
  reviewOnly: boolean; invite: string | undefined; openKeys: boolean;
};

function signInQuery({ reviewOnly, invite, openKeys }: SignInIntent) {
  const query = new URLSearchParams();
  if (reviewOnly) query.set("purpose", "review");
  else {
    if (isUuid(invite)) query.set("ref", invite);
    if (openKeys) query.set("next", "keys");
  }
  return query.size ? `?${query}` : "";
}

export async function beginCustomer(id: string, intent: SignInIntent) {
  await startCustomerProof(id, signInQuery(intent));
}

export type CustomerEmailPreview = { subject: string; url: string; html: string };
export type CustomerEmailReceipt = { email?: string; preview: CustomerEmailPreview | undefined };
const jsonHeaders = { "Content-Type": "application/json" };

export async function beginCustomerEmail(email: string, locale: string,
  intent: SignInIntent | { csrf: string; scope?: LoginMethodScope } | { ownerSignIn: true },
  allowPreview: boolean, signal: AbortSignal): Promise<CustomerEmailPreview | undefined> {
  const linking = "csrf" in intent;
  const query = linking ? linkPurpose(intent.scope) : "ownerSignIn" in intent ? "?purpose=owner-sign-in" : signInQuery(intent);
  const data = await control(`auth/customer/email/begin${query}`, {
    method: "POST", body: JSON.stringify({ email, locale }), signal,
    headers: linking ? { ...jsonHeaders, "X-Relay-CSRF": intent.csrf } : jsonHeaders,
  });
  return readCustomerEmailDelivery(data, allowPreview);
}

export function readCustomerEmailDelivery({ sent, preview }: Record<string, unknown>, allowPreview: boolean, totp = false) {
  if (sent !== true) throw new Error("Email not acknowledged");
  if (preview === undefined && !allowPreview) return undefined;
  if (!allowPreview || location.hostname !== "localhost" || !record(preview)
    || typeof preview.subject !== "string" || typeof preview.html !== "string" || typeof preview.url !== "string")
    throw new Error("Invalid email preview");
  const url = new URL(preview.url);
  if (url.origin !== location.origin || url.username || url.password || url.pathname !== customerEmailCallbackPath
    || url.search || !isCustomerEmailToken(url.hash.slice(1), totp)) throw new Error("Invalid email link");
  return { subject: preview.subject, html: preview.html, url: url.href };
}

export async function finishCustomerEmail(token: string, signal: AbortSignal) {
  if (!isCustomerEmailToken(token)) throw new Error("Invalid email link");
  const { continue_to: path } = await control("auth/customer/email/callback", { method: "POST",
    headers: jsonHeaders, body: JSON.stringify({ token }), signal });
  signal.throwIfAborted();
  if (typeof path !== "string" || !path.startsWith("/")) throw new Error("Invalid email destination");
  const url = new URL(path, location.origin);
  const landing = ["/login", "/app/overview", "/app/keys", "/app/profile"].includes(url.pathname);
  const owner = !url.hash && (url.pathname === "/admin/login" && /^\?identity=(?:profile-code|failed)$/.test(url.search)
    || url.pathname === "/admin/profile" && (/^\?login_link=(?:denied|unavailable|busy)$/.test(url.search)
      || /^\?login_link=finish&link_confirmation=/.test(url.search) &&
        isUuid(url.search.slice("?login_link=finish&link_confirmation=".length))));
  if (url.origin !== location.origin || url.username || url.password || (!landing && !owner))
    throw new Error("Invalid email destination");
  location.replace(url.href);
}

function linkPurpose(scope?: LoginMethodScope) {
  return scope === "owner" ? "?purpose=owner-link" : "?purpose=link";
}

export function beginCustomerLink(id: string, csrf: string, scope?: LoginMethodScope) {
  return startCustomerProof(id, linkPurpose(scope), { "X-Relay-CSRF": csrf });
}

export function beginOwnerProfileSignIn(method: NamedCustomerMethod) {
  return startCustomerProof(method, "?purpose=owner-sign-in");
}

async function startCustomerProof(id: string, query: string, headers?: HeadersInit) {
  if (!namedCustomerMethod(id) && !isUuid(id)) throw new Error("Invalid login method");
  const data = await control(`auth/customer/${id}/begin${query}`, { method: "POST", ...(headers && { headers }) });
  location.assign(customerAuthorizationUrl(data.authorization_url));
}

export function customerAuthorizationUrl(value: unknown) {
  if (typeof value !== "string") throw new Error("Invalid authorization URL");
  let u: URL;
  try { u = new URL(value); }
  catch { throw new Error("Invalid authorization URL"); }
  if (u.username || u.password || u.hash || (u.protocol !== "https:" && !(location.protocol === "http:"
    && u.protocol === "http:" && (/^127(?:\.\d{1,3}){3}$/.test(u.hostname) || u.hostname === "[::1]")))) throw new Error("Invalid authorization origin");
  return u.href;
}

const linkPath = (scope?: LoginMethodScope) => scope === "owner" ? "admin/profile/login-methods" : "account/login-methods";

export async function readCustomerLoginMethods(signal: AbortSignal, confirmation?: string, scope?: LoginMethodScope) {
  const query = confirmation ? `?confirmation=${validatedConfirmation(confirmation)}` : "";
  const { linked, recent_login, pending } = await control(`${linkPath(scope)}${query}`, { signal });
  if (!Array.isArray(linked) || linked.length > 4 || new Set(linked).size !== linked.length
    || !linked.every(customerProofMethod) || typeof recent_login !== "boolean"
    || (pending !== null && (!confirmation || !customerProofMethod(pending))))
    throw new Error("Invalid linked methods");
  return { linked, recentLogin: recent_login, pending };
}

function validatedConfirmation(id: string) {
  if (!isUuid(id)) throw new Error("Invalid link confirmation");
  return id;
}

export async function finishCustomerLink(csrf: string, confirmation: string, expected: CustomerProofMethod, scope?: LoginMethodScope) {
  const { linked } = await control(`${linkPath(scope)}/finish?confirmation=${validatedConfirmation(confirmation)}`,
    { method: "POST", headers: { "X-Relay-CSRF": csrf } });
  if (linked !== expected) throw new Error("Invalid linked method");
}

export function normalizeDisplayName(raw: string): string | null | undefined {
  if (/[\p{Cc}\p{Bidi_Control}\u2028\u2029]/u.test(raw)) return undefined;
  const name = raw.replace(/^\p{White_Space}+|\p{White_Space}+$/gu, "");
  return [...name].length <= 64 ? name || null : undefined;
}

export function readDisplayName(value: unknown): string | null {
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
  if (!isUuid(data.workspace_id) || typeof data.csrf_token !== "string"
    || !csrfText.test(data.csrf_token) || !record(data.wallet) || data.wallet.currency !== "USD" || data.wallet.precision !== 6)
    throw new Error("Invalid customer account");
  if (data.service_mode !== undefined && data.service_mode !== "qualification" && data.service_mode !== "maintenance")
    throw new Error("Invalid customer service mode");
  if (data.api_enabled !== undefined && typeof data.api_enabled !== "boolean")
    throw new Error("Invalid customer API access");
  const reserved = amount(data.wallet.reserved_micro_usd), inference = amount(data.wallet.inference_reserved_micro_usd);
  const refund = amount(data.wallet.refund_reserved_micro_usd);
  if (inference + refund !== reserved) throw new Error("Invalid reserve breakdown");
  return { workspaceId: data.workspace_id, csrf: data.csrf_token, available: amount(data.wallet.available_micro_usd),
    reserved, inference, refund, paused: data.service_mode === "maintenance", apiEnabled: data.api_enabled !== false,
    ownerSessionActive: data.owner_session_active === true,
    displayName: readDisplayName(data.display_name ?? null), emailName: readDisplayName(data.email_name ?? null),
    passwordResetUrl: passwordResetUrl(data.password_reset_url) };
}

export type CustomerAccount = Awaited<ReturnType<typeof readCustomer>>;

export function customerReadNeedsSignIn(error: unknown) {
  return error instanceof ControlError && (error.status === 401 || error.status === 403);
}

export async function logoutCustomer(csrf: string) {
  const data = await control("auth/customer/logout", { method: "POST", headers: { "X-Relay-CSRF": csrf } });
  if (data.signed_out !== true) throw new Error("Logout not acknowledged");
}
