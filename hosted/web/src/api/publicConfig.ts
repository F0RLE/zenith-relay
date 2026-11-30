import type { InstallationBrand } from "../installation";
import { uuidText } from "./control";
import { namedCustomerMethod, type CustomerLoginMethod } from "./customer";
const endpoint = "/api/hosted/v1/public/config";
const localLogo = /^\/api\/hosted\/v1\/public\/logo\?v=[\da-f]{64}$/u;

export const policyKinds = ["terms", "privacy", "refunds", "support"] as const;
export type PolicyKind = typeof policyKinds[number];
type PolicyLinks = Partial<Record<PolicyKind, string>>;
export type ClosedSite = InstallationBrand & {
  policyLinks?: PolicyLinks; loginMethods?: readonly CustomerLoginMethod[]; landingActivity?: true; referralsEnabled?: true;
};
const object = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

export function publicHttpsUrl(value: unknown): string {
  if (typeof value !== "string" || value.length > 2048 || !value.startsWith("https://") || /[\\?#\s\p{Cc}]/u.test(value)) throw new Error("Invalid public URL");
  const url = new URL(value);
  if (url.protocol !== "https:" || url.username || url.password || url.href !== value) throw new Error("Invalid public URL");
  return url.href;
}

function readPolicyLinks(value: unknown): PolicyLinks {
  if (!object(value) || Object.keys(value).some(k => !policyKinds.some(kind => kind === k))) throw new Error("Invalid policy links");
  const links: PolicyLinks = {};
  for (const key of policyKinds) {
    if (Object.hasOwn(value, key)) links[key] = publicHttpsUrl(value[key]);
  }
  return links;
}

export function readPublicConfig(value: unknown): ClosedSite {
  if (object(value) && object(value.meta) && value.meta.api_version === "1"
    && typeof value.meta.request_id === "string" && /^[\da-f]{8}(-[\da-f]{4}){3}-[\da-f]{12}$/i.test(value.meta.request_id)
    && object(value.data)) {
    const { display_name, logo_url, login_methods, email_login_method, registration_open, studio_enabled } = value.data;
    if (typeof display_name === "string" && display_name.trim() === display_name
      && Array.from(display_name).length > 0 && Array.from(display_name).length <= 64
      && !/\p{Cc}/u.test(display_name) && registration_open === false && studio_enabled === false
      && Array.isArray(login_methods) && login_methods.length <= 3
      && new Set(login_methods).size === login_methods.length
      && login_methods.every((id): id is string => namedCustomerMethod(id) || typeof id === "string" && uuidText.test(id))
      && login_methods.filter(id => !namedCustomerMethod(id)).length <= 1
      && (email_login_method === undefined || (typeof email_login_method === "string"
        && uuidText.test(email_login_method) && login_methods.includes(email_login_method)))) {
      const loginMethods = login_methods.map((id): CustomerLoginMethod => ({
        id, kind: namedCustomerMethod(id) ? id : id === email_login_method ? "email" : "oidc",
      }));
      return { displayName: display_name,
        ...(typeof logo_url === "string" && localLogo.test(logo_url) ? { logoUrl: logo_url } : {}),
        ...(loginMethods.length ? { loginMethods } : {}),
        ...(value.data.landing_activity === true ? { landingActivity: true as const } : {}),
        ...(value.data.referrals_enabled === true ? { referralsEnabled: true as const } : {}),
        ...(value.data.policy_links === undefined ? {} : { policyLinks: readPolicyLinks(value.data.policy_links) }) };
    }
  }
  throw new Error("Incompatible public config");
}

export async function fetchPublicConfig(signal: AbortSignal): Promise<ClosedSite> {
  const response = await fetch(endpoint, {
    method: "GET", mode: "same-origin", credentials: "omit", redirect: "error", cache: "no-store",
    headers: { Accept: "application/json" }, signal,
  });
  if (!response.ok || response.headers.get("content-type")?.split(";")[0]?.trim() !== "application/json") {
    throw new Error("Public config unavailable");
  }
  return readPublicConfig(await response.json());
}
