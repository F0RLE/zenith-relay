// Ordered presentation contract. The server still validates every return target.
export const hostedOwnerPages = [
  { id: "overview", name: "nav.overview", area: "main", login: false },
  { id: "connections", name: "nav.connections", area: "main", login: true },
  { id: "pools", name: "nav.pool", area: "main", login: false },
  { id: "usage", name: "nav.usage", area: "main", login: true },
  { id: "notifications", name: "shell.notifications", area: "main", login: false },
  { id: "payment-methods", name: "paymentBuilder.title", area: "billing", login: false },
  { id: "referrals", name: "referral.ownerTitle", area: "service", login: true },
  { id: "profile", name: "nav.profile", area: "account", login: true },
] as const;

export type HostedOwnerSection = typeof hostedOwnerPages[number]["id"];
export const hostedOwnerSections: readonly HostedOwnerSection[] = hostedOwnerPages.map(page => page.id);
export const ownerSectionPath = (id: HostedOwnerSection) => `/admin/${id}`;

export const hostedDesktopAccessPath = "/admin/connections?tab=api#desktop-access";

export function isHostedOwnerSection(id: string): id is HostedOwnerSection {
  return (hostedOwnerSections as readonly string[]).includes(id);
}

// Presentation only. The Hosted page keeps its cookies, credentials and API calls.
export type HostedOwnerState =
  | { kind: "guest" | "code" | "cancelled" | "rejected" | "unsupported" | "unavailable" }
  | { kind: "workspace"; section: HostedOwnerSection | null; sections: HostedOwnerSection[] };
