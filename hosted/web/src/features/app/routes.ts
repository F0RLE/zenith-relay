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

export const customerKeysPath = "/app/keys";
export const customerKeysLoginPath = "/login?next=keys";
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

export const ownerMainPages = [
  { id: "overview", name: "nav.overview", group: "" },
  { id: "connections", name: "nav.connections", group: "nav.resources" },
  { id: "pools", name: "nav.pool", group: "nav.resources" },
  { id: "usage", name: "nav.usage", group: "nav.events" },
  { id: "notifications", name: "shell.notifications", group: "nav.events" },
] as const;

export const ownerAccountPages = [{ id: "profile", name: "nav.profile" }] as const;
export const ownerPages = [...ownerMainPages, ...ownerAccountPages] as const;
export const ownerWorkspaceMainPages = [...ownerMainPages, { id: "payment-methods", name: "paymentBuilder.title" }] as const;
export const ownerProfilePath = "/admin/profile";
export const readinessPage = "/admin/operations/setup";
export const ownerServicePages = [
  { id: "readiness", name: "readiness.title", href: readinessPage },
  { id: "operations", name: "operations.title", href: "/admin/operations" },
  { id: "payments", name: "refund.title", href: "/admin/payments" },
  { id: "referrals", name: "referral.ownerTitle", href: "/admin/referrals" },
] as const;
export const ownerConnectionsPath = "/admin/connections";
export const ownerConnectionsTabs = [
  ["accounts", "connections.accounts"],
  ["api", "connections.apiProviders"],
  ["proxies", "ownerProxies.title"],
  ["automations", "connections.automations"],
  ["trash", "connections.trash"],
] as const;
export type OwnerConnectionsTab = (typeof ownerConnectionsTabs)[number][0];

export function isOwnerConnectionsTarget(target: string) {
  return target === ownerConnectionsPath ||
    ownerConnectionsTabs.some(([id]) => target === `${ownerConnectionsPath}?tab=${id}`);
}

export const ownerPoolPath = "/admin/pools";
export const ownerPoolModelsPath = `${ownerPoolPath}?tab=models`;
export const legacyOwnerModelsPath = "/admin/models";
export const ownerUsagePath = "/admin/usage";
export const ownerRequestPrefix = `${ownerUsagePath}/requests/`;
export function ownerReportPageAt(path: string) {
  if (path === "/admin/overview") return "overview";
  if (path === ownerUsagePath) return "usage";
  if (path.startsWith(ownerRequestPrefix) && /^[^/]+$/.test(path.slice(ownerRequestPrefix.length))) return "request";
}

export function ownerWorkspacePageAt(path: string) {
  return ownerReportPageAt(path) ?? (path === legacyOwnerModelsPath ? "pools"
    : path === ownerProfilePath ? "profile"
    : /^\/admin\/customers\/[^/]+$/.test(path) ? "customer"
    : ownerServicePages.find(item => item.href === path)?.id
      ?? ownerWorkspaceMainPages.find(item => path === `/admin/${item.id}`)?.id);
}

export type OwnerReportPage = NonNullable<ReturnType<typeof ownerReportPageAt>>;
export const ownerPoolTabs = [["members", "pool.members"], ["models", "nav.models"]] as const;
export type OwnerPoolTab = (typeof ownerPoolTabs)[number][0];

export function ownerPoolTabAt({ pathname, search }: Pick<URL, "pathname" | "search">): OwnerPoolTab {
  return pathname.replace(/\/$/, "") === legacyOwnerModelsPath || new URLSearchParams(search).get("tab") === "models"
    ? "models" : "members";
}

export const ownerCustomerCabinetLink = {
  id: "customer-cabinet", name: "nav.customerCabinet", href: "/app/overview", newTab: true,
} as const;
export const customerOwnerLink = {
  id: "owner-dashboard", name: "nav.ownerDashboard", href: "/admin/overview",
} as const;

export type CustomerPage = (typeof customerPages)[number]["id"];
export type CustomerProfileSection = (typeof customerProfileSections)[number];
export type OwnerPage = (typeof ownerPages)[number]["id"] | OwnerReportPage;
export type HostedPage = CustomerPage | OwnerPage;
export type HostedArea = "customer" | "owner";
export type HostedRoute =
  | { area: "customer"; page: CustomerPage; found: boolean; profileSection?: CustomerProfileSection; poolTab?: never }
  | { area: "owner"; page: OwnerPage; found: boolean; profileSection?: never; poolTab?: OwnerPoolTab };

export function customerPageAt(url: URL): CustomerPage | undefined {
  if (!/^\/app(?:\/[^/]+)?\/?$/.test(url.pathname)) return;
  const route = readHostedRoute(url);
  return route.found && route.area === "customer" ? route.page : undefined;
}

export function readHostedRoute(url: URL): HostedRoute {
  const legacy = url.pathname === "/preview.html";
  const parts = url.pathname.split("/").filter(Boolean);
  const candidate = legacy ? url.searchParams.get("page") ?? "overview" : parts[1] ?? "overview";
  if (url.pathname.startsWith("/admin")) {
    const page = ownerReportPageAt(url.pathname) ?? (parts[0] === "admin" && parts.length <= 2
      ? candidate === "models" ? "pools" : ownerPages.find(item => item.id === candidate)?.id : undefined);
    return { area: "owner", page: page ?? "overview", found: page !== undefined,
      ...(page === "pools" && { poolTab: ownerPoolTabAt(url) }) };
  }
  const area = "customer";
  if (!legacy && (parts[0] !== "app" || parts.length > 2)) return { area, page: "overview", found: false };
  if (candidate === "overview" && url.searchParams.get("panel") === "account")
    return { area, page: "profile", profileSection: "security", found: true };
  if (candidate === "profile" || candidate === "billing") {
    const legacyTab = candidate === "profile" ? url.searchParams.get("tab") : null;
    const profileSection = customerProfileAnchor(url) ?? customerProfileSection(legacyTab);
    return { area, page: "profile", found: true, ...(profileSection ? { profileSection } : {}) };
  }
  const page = customerPages.find(item => item.id === candidate)?.id;
  return { area, page: page ?? "overview", found: page !== undefined };
}

export function hostedPageUrl(area: HostedArea, page: HostedPage, current: URL, profileSection?: CustomerProfileSection): URL {
  const url = new URL(current);
  url.hash = "";
  url.search = "";
  const profile = area === "customer" && page === "profile";
  if (current.pathname === "/preview.html" && area === "customer") url.searchParams.set("page", page);
  else url.pathname = profile ? customerProfilePath : `/${area === "owner" ? "admin" : "app"}/${page}`;
  if (profile && profileSection) url.hash = profileSection;
  return url;
}
