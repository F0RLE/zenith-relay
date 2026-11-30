import { control, record } from "./control";
import { confirmWithOwner } from "./ownerSession";
import { ownerSignInDestination } from "./ownerUsage";

export type OwnerMethod = "google" | "telegram";
type LinkStatus = "linked" | "unlinked" | "unavailable";

export function ownerMethodLabel(method: OwnerMethod) {
  return method === "google" ? "Google" : "Telegram";
}

const isMethod = (v: unknown): v is OwnerMethod => v === "google" || v === "telegram";

export async function readOwnerMethods(signal: AbortSignal) {
  const { methods } = await control("auth/admin/methods", { signal });
  if (!Array.isArray(methods) || methods.length > 2 || !methods.every(isMethod)
    || new Set(methods).size !== methods.length) throw new Error("Invalid owner methods");
  return methods;
}

export async function readOwnerLinks(signal: AbortSignal) {
  const { methods } = await control("admin/identity-links", { signal });
  if (!Array.isArray(methods) || methods.length > 2) throw new Error("Invalid owner links");
  const seen = new Set<OwnerMethod>();
  return methods.map((v: unknown): { provider: OwnerMethod; status: LinkStatus } => {
    if (!record(v) || !isMethod(v.provider) || seen.has(v.provider)
      || (v.status !== "linked" && v.status !== "unlinked" && v.status !== "unavailable"))
      throw new Error("Invalid owner link");
    seen.add(v.provider);
    return { provider: v.provider, status: v.status };
  });
}

export function ownerAuthorizationUrl(method: OwnerMethod, value: unknown) {
  if (typeof value !== "string" || value.length > 8192) return;
  const provider = method === "google" ? "https://accounts.google.com/o/oauth2/v2/auth" : "https://oauth.telegram.org/auth";
  const url = URL.parse(value);
  if (url && url.protocol === "https:" && !url.username && !url.password && !url.hash
    && url.origin + url.pathname === provider) return provider + url.search;
}

export async function beginOwnerIdentity(method: OwnerMethod, search: string) {
  const target = ownerSignInDestination(search);
  const query = target === "/admin/overview" ? "" : "?" + new URLSearchParams({ return: target });
  const data = await control(`auth/admin/${method}/begin${query}`, { method: "POST" });
  const url = ownerAuthorizationUrl(method, data.authorization_url);
  if (!url) throw new Error("Owner sign-in not started");
  return url;
}

export function changeOwnerLink(csrf: string, provider: OwnerMethod, action: "link" | "unlink") {
  const path = "admin/identity-links";
  return confirmWithOwner(path, csrf, { provider, action }, path, data =>
    action === "link" ? ownerAuthorizationUrl(provider, data.authorization_url) : data.applied === true ? true : undefined);
}

export async function finishOwnerIdentity(csrf?: string) {
  const data = await control("auth/admin/identity/finish", {
    method: "POST", ...(csrf ? { headers: { "X-Relay-CSRF": csrf } } : {}),
  });
  if (csrf && data.applied === true) return { step: "linked" } as const;
  if (!csrf && typeof data.destination === "string") {
    const target = ownerSignInDestination("?" + new URLSearchParams({ return: data.destination }));
    if (data.signed_in === true && data.second_factor_required === undefined) return { step: "signed-in", target } as const;
    if (data.second_factor_required === true && data.signed_in === undefined) return { step: "code", target } as const;
  }
  throw new Error("Owner identity not confirmed");
}
