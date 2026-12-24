import { control, InvalidControlResponse, isUnixMillis, record, isUuid } from "../control";
import { namedCustomerMethod, readDisplayName, type NamedCustomerMethod } from "../customer/customer";

export type OwnerProfileMethod = NamedCustomerMethod | "email";
const validMethod = (value: unknown): value is OwnerProfileMethod => namedCustomerMethod(value) || value === "email";
const headers = (csrf: string) => ({ "X-Relay-CSRF": csrf });
const path = "admin/profile";

function methods(value: unknown) {
  if (!Array.isArray(value) || !value.every(validMethod) || new Set(value).size !== value.length)
    throw new InvalidControlResponse("Invalid profile methods");
  return value;
}

export async function readOwnerProfile(signal: AbortSignal) {
  const data = await control(path, { signal });
  if (typeof data.linking_open !== "boolean" || typeof data.two_factor !== "boolean"
    || (data.fallback_name !== null && typeof data.fallback_name !== "string"))
    throw new InvalidControlResponse("Invalid owner profile");
  return {
    name: readDisplayName(data.display_name),
    fallbackName: data.fallback_name,
    configured: methods(data.configured_methods),
    linked: methods(data.linked),
    linkingOpen: data.linking_open,
    twoFactor: data.two_factor,
  };
}

export async function saveOwnerName(csrf: string, name: string | null) {
  const data = await control(path, { method: "PATCH", body: JSON.stringify({ display_name: name ?? "" }),
    headers: { ...headers(csrf), "Content-Type": "application/json" } });
  return readDisplayName(data.display_name);
}

export async function readOwnerProfileMethods(signal: AbortSignal) {
  return methods((await control("auth/admin/profile-methods", { signal })).methods);
}

export async function unlinkOwnerProfileMethod(csrf: string, method: OwnerProfileMethod) {
  const data = await control(`${path}/login-methods/${method}`, { method: "DELETE", headers: headers(csrf) });
  if (typeof data.session_ended !== "boolean") throw new Error("Invalid unlink result");
  return data.session_ended;
}

const platforms = ["windows", "mac", "linux", "android", "ios", "unknown"] as const;
const browsers = ["chrome", "firefox", "safari", "edge", "unknown"] as const;
type Device = {
  platform: typeof platforms[number]; browser: typeof browsers[number]; country: string | null;
  city: string | null; region: string | null; client?: "desktop";
};
export type OwnerProfileSession = {
  id: string; scope: "owner" | "customer"; current: boolean; device: Device | null; activeMs: number;
};

function member<const T extends readonly string[]>(list: T, value: unknown): value is T[number] {
  return typeof value === "string" && list.includes(value);
}

function device(value: unknown): Device | null {
  if (!record(value)) return null;
  const location = (item: unknown) => typeof item === "string" && item.length <= 96 ? item : null;
  return {
    platform: member(platforms, value.platform) ? value.platform : "unknown",
    browser: member(browsers, value.browser) ? value.browser : "unknown",
    ...(value.client === "desktop" ? { client: value.client } : {}),
    country: typeof value.country === "string" && /^[A-Z]{2}$/.test(value.country) ? value.country : null,
    city: location(value.city), region: location(value.region),
  };
}

export async function readOwnerProfileSessions(signal: AbortSignal): Promise<OwnerProfileSession[]> {
  const { sessions } = await control(`${path}/sessions`, { signal });
  if (!Array.isArray(sessions)) throw new InvalidControlResponse("Invalid sessions");
  return sessions.map(value => {
    if (!record(value) || !isUuid(value.id) || (value.scope !== "owner" && value.scope !== "customer")
      || typeof value.current !== "boolean" || !isUnixMillis(value.active_ms)) throw new InvalidControlResponse("Invalid session");
    return { id: value.id, scope: value.scope, current: value.current, device: device(value.device), activeMs: value.active_ms };
  });
}

export async function endOwnerProfileSession(csrf: string, { scope, id }: OwnerProfileSession) {
  const data = await control(`${path}/sessions/${scope}/${id}`, { method: "DELETE", headers: headers(csrf) });
  if (typeof data.ended !== "boolean") throw new InvalidControlResponse("Invalid session result");
  return data.ended;
}

export async function openOwnerProfileCabinet(csrf: string, signal: AbortSignal) {
  const { outcome } = await control(`${path}/cabinet`, { method: "POST", signal, headers: headers(csrf) });
  const outcomes = ["signed_in", "existing", "totp", "another_account", "not_linked", "unavailable"] as const;
  if (!member(outcomes, outcome)) throw new Error("Invalid cabinet result");
  return outcome;
}
