import { hostedOwnerPages, ownerSectionPath } from "@shared/hosted/hostedOwnerWorkspace";

export const customerMainPages = [
  { id: "overview", name: "nav.overview" },
  { id: "keys", name: "nav.keys" },
  { id: "usage", name: "nav.usage" },
  { id: "models", name: "nav.models" },
  { id: "status", name: "common.status" },
] as const;

export const customerAccountPages = [
  { id: "profile", name: "nav.profile" },
] as const;

export const customerPages = [...customerMainPages, ...customerAccountPages] as const;

export function publicPageAt(pathname: string) {
  return pathname === "/docs" ? "guide" : pathname === "/legal" ? "legal" : pathname === "/status" ? "status" : null;
}

export const customerKeysPath = "/app/keys";
export function customerLoginPath(openKeys: boolean, invite: string | undefined) {
  const query = new URLSearchParams();
  if (openKeys) query.set("next", "keys");
  if (invite) query.set("ref", invite);
  return query.size ? `/login?${query}` : "/login";
}
export const customerProfilePath = "/app/profile";
const customerProfileSections = ["balance", "referrals", "security"] as const;

export function customerProfileAnchor(url: URL): CustomerProfileSection | undefined {
  return customerProfileSection(url.hash.slice(1));
}

function customerProfileSection(value: string | null): CustomerProfileSection | undefined {
  return value === "account" ? "security" : customerProfileSections.find(section => section === value);
}

export function customerWalletEntryPath(id: string): string {
  return `${customerProfilePath}?${new URLSearchParams({ id })}`;
}

export const ownerRuntimeMainPages = hostedOwnerPages.filter(page => page.area === "main" || page.area === "service");
export const ownerAccountPages = hostedOwnerPages.filter(page => page.area === "account");
export const ownerWorkspaceMainPages = hostedOwnerPages.filter(page => page.area !== "account");
export const ownerProfilePath = ownerSectionPath("profile");
export const ownerCabinetPath = `${ownerProfilePath}?open=cabinet`;
export const readinessPage = "/admin/operations/setup";
export const ownerServicePath = "/admin/service";
export const ownerServicePages = [
  { id: "readiness", name: "readiness.title", href: readinessPage },
  { id: "payments", name: "refund.title", href: "/admin/payments" },
  ...hostedOwnerPages.filter(page => page.area === "service").map(page => ({ ...page, href: ownerSectionPath(page.id) })),
] as const;
export const ownerConnectionsPath = ownerSectionPath("connections");
const accountsConnectionsTab = ["accounts", "connections.accounts"] as const;
const apiConnectionsTab = ["api", "connections.apiProviders"] as const;
const proxiesConnectionsTab = ["proxies", "ownerProxies.title"] as const;
const trashConnectionsTab = ["trash", "connections.trash"] as const;
const apiOnlyConnectionsTabs = [apiConnectionsTab, proxiesConnectionsTab, trashConnectionsTab] as const;
export const ownerConnectionsTabs = [
  accountsConnectionsTab,
  apiConnectionsTab,
  proxiesConnectionsTab,
  ["automations", "connections.automations"],
  trashConnectionsTab,
] as const;
export const savedConnectionsTabs = (accounts: boolean) => accounts ? ownerConnectionsTabs : apiOnlyConnectionsTabs;
export type OwnerConnectionsTab = (typeof ownerConnectionsTabs)[number][0];
export type SavedConnectionsTab = OwnerConnectionsTab;

export function isOwnerConnectionsTarget(target: string) {
  return target === ownerConnectionsPath ||
    ownerConnectionsTabs.some(([id]) => target === `${ownerConnectionsPath}?tab=${id}`);
}

export const ownerPoolPath = ownerSectionPath("pools");
export const ownerPoolModelsPath = `${ownerPoolPath}?tab=models`;
export const ownerOverviewPath = ownerSectionPath("overview");
export const ownerWorkersPath = `${ownerOverviewPath}?tab=workers`;
export const legacyOwnerWorkersPath = `${ownerPoolPath}?tab=workers`;
export function isWorkersView(url: URL) {
  return url.pathname === ownerOverviewPath && url.searchParams.get("tab") === "workers";
}
export const legacyOwnerModelsPath = "/admin/models";
export const legacyOwnerEconomicsPath = "/admin/economics";
export const ownerUsagePath = ownerSectionPath("usage");
export const ownerRequestPrefix = `${ownerUsagePath}/requests/`;
export function ownerReportPageAt(path: string) {
  if (path === ownerSectionPath("overview") || path === legacyOwnerEconomicsPath) return "overview";
  if (path === ownerUsagePath) return "usage";
  if (path.startsWith(ownerRequestPrefix) && /^[^/]+$/.test(path.slice(ownerRequestPrefix.length))) return "request";
}

export function ownerWorkspacePageAt(path: string) {
  return ownerReportPageAt(path) ?? (path === legacyOwnerModelsPath ? "pools"
    : path === ownerProfilePath ? "profile"
    : path === ownerServicePath ? "readiness"
    : /^\/admin\/customers\/[^/]+$/.test(path) ? "customer"
    : ownerServicePages.find(item => item.href === path)?.id
      ?? ownerWorkspaceMainPages.find(item => path === ownerSectionPath(item.id))?.id);
}

export type OwnerReportPage = NonNullable<ReturnType<typeof ownerReportPageAt>>;
export const ownerPoolTabs = [["members", "pool.members"], ["models", "pool.modelRules"]] as const;
export type OwnerPoolTab = (typeof ownerPoolTabs)[number][0];

export function ownerPoolTabAt({ pathname, search }: Pick<URL, "pathname" | "search">): OwnerPoolTab {
  const tab = new URLSearchParams(search).get("tab");
  if (pathname.replace(/\/$/, "") === legacyOwnerModelsPath || tab === "models") return "models";
  return "members";
}

export const ownerCustomerCabinetLink = {
  id: "customer-cabinet", name: "nav.customerCabinet", href: "/app/overview", newTab: true,
} as const;
export const customerOwnerLink = {
  id: "owner-dashboard", name: "nav.ownerDashboard", href: "/admin/overview",
} as const;

export type CustomerPage = (typeof customerPages)[number]["id"];
export type CustomerProfileSection = (typeof customerProfileSections)[number];

export function customerPageAt(url: URL): CustomerPage | undefined {
  const path = /^\/app(?:\/([^/]+))?\/?$/.exec(url.pathname);
  if (!path) return;
  const page = path[1] ?? "overview";
  if (page === "billing" || (page === "overview" && url.searchParams.get("panel") === "account")) return "profile";
  return customerPages.find(item => item.id === page)?.id;
}

export function profileSectionAt(url: URL): CustomerProfileSection | undefined {
  const path = url.pathname.replace(/\/$/, "");
  if ((path === "/app" || path === "/app/overview") && url.searchParams.get("panel") === "account") return "security";
  return customerProfileAnchor(url) ?? (path === customerProfilePath ? customerProfileSection(url.searchParams.get("tab")) : undefined);
}
