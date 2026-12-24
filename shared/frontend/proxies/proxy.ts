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
  timezoneExpiresAtMs?: number | null;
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
  network?: { asn: number | null; org: string | null; isp: string | null } | null;
  recentChecks?: ("success" | "timeout" | "failed")[];
  proxyId: string;
  checkedAtMs: number;
  elapsedMs: number;
  ip: string | null;
  countryCode: string | null;
  errorCode: string | null;
};

export type ProxyImportLine = { value: string; line: number };

export function proxyImportLines(text: string): ProxyImportLine[] {
  return text.split(/\r?\n/).flatMap((raw, index) => {
    const value = raw.trim();
    return value ? [{ value, line: index + 1 }] : [];
  });
}
