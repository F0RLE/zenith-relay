/** Redacted endpoint and check results; no proxy credentials. */
export type ProxyPoolEntry = {
  id: string;
  label?: string | null;
  endpoint: string;
  assignedAccountIds: string[];
  /** Declared in the proxy username; observed geography belongs to lastCheck. */
  countryCode: string | null;
  region: string | null;
  createdAtMs: number;
  timezone?: string | null;
  lastCheck?: ProxyCheckResult | null;
};

export type ProxyCheckResult = {
  /** Probe offsets exclude queue; total includes optional location checks. */
  timing?: { queueMs: number; totalMs: number; responseHeadersMs?: number | null; responseCompleteMs?: number | null } | null;
  ipv4?: string | null;
  ipv6?: string | null;
  secondaryCheckError?: string | null;
  timezone?: string | null;
  region?: string | null;
  city?: string | null;
  locationSource?: "cloudflare" | "ipwhois" | null;
  locationErrorCode?: string | null;
  proxyId: string;
  checkedAtMs: number;
  elapsedMs: number;
  ip: string | null;
  countryCode: string | null;
  errorCode: string | null;
};
