export const accountSignInMethods = {
  codex: "Codex",
  siwc: "SIWC",
  excel_bps: "Excel",
} as const;

export type AccountSignInMethod = keyof typeof accountSignInMethods;
export const accountSignInMethodIds = Object.keys(accountSignInMethods) as AccountSignInMethod[];
/** Prefer the shared limit to an estimate. The host decides which methods can be offered. */
export const quotaSignInOrder = ["excel_bps", "codex"] as const satisfies readonly AccountSignInMethod[];

export function isAccountSignInMethod(value: unknown): value is AccountSignInMethod {
  return typeof value === "string" && Object.hasOwn(accountSignInMethods, value);
}

export type AccountConnectorDescriptor = {
  id: string;
  providerFamily: "openai" | "anthropic" | "google" | "moonshot" | "xai" | "meta" | "cognition";
  oauthClientKind?: AccountSignInMethod;
  signInFlow: "authorization_code_pkce" | "dynamic_client_pkce" | "device_authorization";
};

// A server can advertise an adapter, but cannot teach a client to trust a
// different issuer, authorization URL or callback flow.
const openAi = (oauthClientKind: AccountSignInMethod) => ({
  id: `openai.${oauthClientKind}`, providerFamily: "openai", oauthClientKind, origin: "https://auth.openai.com",
} as const);
export const signInAdapters = {
  codex: { ...openAi("codex"), signInFlow: "authorization_code_pkce", path: "/oauth/authorize" },
  siwc: { ...openAi("siwc"), signInFlow: "dynamic_client_pkce", path: "/api/accounts/authorize" },
  excel_bps: { ...openAi("excel_bps"), signInFlow: "authorization_code_pkce", path: "/api/accounts/authorize" },
} as const satisfies Record<AccountSignInMethod, AccountConnectorDescriptor & { origin: string; path: string }>;

/** Keep server order. An explicit empty or unsupported catalog never enables legacy defaults. */
export function connectorSignInMethods(catalog: unknown): AccountSignInMethod[] {
  if (!Array.isArray(catalog) || catalog.length > 64) return [];
  const seen = new Set<string>();
  const methods: AccountSignInMethod[] = [];
  for (const item of catalog) {
    if (!item || typeof item !== "object" || typeof item.id !== "string" || seen.has(item.id)) return [];
    seen.add(item.id);
    const method = accountSignInMethodIds.find(id => signInAdapters[id].id === item.id);
    if (!method) continue;
    const adapter: AccountConnectorDescriptor = signInAdapters[method];
    if (adapter.providerFamily === item.providerFamily && adapter.signInFlow === item.signInFlow
      && adapter.oauthClientKind === item.oauthClientKind)
      methods.push(method);
  }
  return methods;
}

/** A saved route may outlive its sign-in option, but not change provider family. */
export function accountRouteMethods(current: AccountSignInMethod | null | undefined,
  available: readonly AccountSignInMethod[], saved: readonly AccountSignInMethod[]) {
  const choices = new Set([...available, ...saved]);
  if (current) choices.add(current);
  return [...choices].filter(method => !current || signInAdapters[current].providerFamily === signInAdapters[method].providerFamily);
}
