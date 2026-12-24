import { defaultSiteName, type InstallationBrand } from "@/installation";
import { control, isUuid, record } from "../control";
import { namedCustomerMethod, type CustomerLoginMethod } from "../customer/customer";
const endpoint = "/api/hosted/v1/public/config";
const localLogo = /^\/api\/hosted\/v1\/public\/logo\?v=[\da-f]{64}$/u;

export const policyDocumentKinds = ["terms", "privacy", "refunds"] as const;
export type PolicyDocument = typeof policyDocumentKinds[number];
export const policyKinds = [...policyDocumentKinds, "support"] as const;
export type PolicyKind = typeof policyKinds[number];
type PolicyLinks = Partial<Record<PolicyKind, string>>;
export type ClosedSite = InstallationBrand & {
  policyLinks?: PolicyLinks; policyDocuments?: readonly PolicyDocument[];
  loginMethods?: readonly CustomerLoginMethod[]; localCabinet?: true;
  landingActivity?: true; modelStatus?: true;
};
export const canOpenCustomerCabinet = (site: ClosedSite) => !!(site.loginMethods?.length || site.localCabinet);

export function publicHttpsUrl(value: unknown): string {
  if (typeof value !== "string" || value.length > 2048 || !value.startsWith("https://") || /[\\?#\s\p{Cc}]/u.test(value)) throw new Error("Invalid public URL");
  const url = new URL(value);
  if (url.protocol !== "https:" || url.username || url.password || url.href !== value) throw new Error("Invalid public URL");
  return url.href;
}

function readPolicyLinks(value: unknown): PolicyLinks {
  if (!record(value) || Object.keys(value).some(k => !policyKinds.some(kind => kind === k))) throw new Error("Invalid policy links");
  const links: PolicyLinks = {};
  for (const key of policyKinds) {
    if (Object.hasOwn(value, key)) links[key] = publicHttpsUrl(value[key]);
  }
  return links;
}

function readPolicyDocuments(value: unknown): PolicyDocument[] {
  if (!Array.isArray(value) || !value.length || value.length > policyDocumentKinds.length
    || !value.every((kind): kind is PolicyDocument => policyDocumentKinds.some(key => key === kind))
    || new Set(value).size !== value.length) throw new Error("Invalid policy documents");
  return value;
}

export async function fetchPolicyDocument(kind: PolicyDocument, signal: AbortSignal): Promise<string> {
  const { text } = await control(`public/policies/${kind}`, { credentials: "omit", signal });
  if (typeof text !== "string" || !text.trim() || text.length > 65_536) throw new Error("Invalid policy text");
  return text;
}

export function readPublicConfig(value: unknown): ClosedSite {
  if (record(value) && record(value.meta) && value.meta.api_version === "1"
    && typeof value.meta.request_id === "string" && isUuid(value.meta.request_id.toLowerCase())
    && record(value.data)) {
    const { display_name, logo_url, login_methods, email_login_method, email_preview, registration_open, studio_enabled } = value.data;
    if (typeof display_name === "string" && display_name.trim() === display_name
      && Array.from(display_name).length > 0 && Array.from(display_name).length <= 64
      && !/\p{Cc}/u.test(display_name) && typeof registration_open === "boolean" && studio_enabled === false
      && Array.isArray(login_methods) && login_methods.length <= 4
      && (!registration_open || login_methods.length > 0)
      && (value.data.local_cabinet === undefined || (value.data.local_cabinet === true && login_methods.length === 0))
      && new Set(login_methods).size === login_methods.length
      && login_methods.every((id): id is string => id === "email" || namedCustomerMethod(id) || isUuid(id))
      && login_methods.filter(isUuid).length <= 1
      && (email_preview === undefined || (email_preview === true && login_methods.includes("email")))
      && (email_login_method === undefined || (isUuid(email_login_method) && login_methods.includes(email_login_method)))) {
      const loginMethods = login_methods.map((id): CustomerLoginMethod => ({
        id, kind: id === "email" || namedCustomerMethod(id) ? id : id === email_login_method ? "email" : "oidc",
        ...(id === "email" && email_preview === true ? { preview: true as const } : {}),
      }));
      return { displayName: display_name === "Relay Hosted" ? defaultSiteName : display_name,
        ...(typeof logo_url === "string" && localLogo.test(logo_url) ? { logoUrl: logo_url } : {}),
        ...(loginMethods.length ? { loginMethods } : {}),
        ...(value.data.local_cabinet === true ? { localCabinet: true as const } : {}),
        ...(value.data.landing_activity === true ? { landingActivity: true as const } : {}),
        ...(value.data.model_status === true ? { modelStatus: true as const } : {}),
        ...(value.data.policy_documents === undefined ? {} : { policyDocuments: readPolicyDocuments(value.data.policy_documents) }),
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
