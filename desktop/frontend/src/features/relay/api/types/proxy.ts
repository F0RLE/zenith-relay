import type { ProxyPoolEntry } from "@shared/proxies/proxy";
export type { ProxyCheckResult, ProxyPoolEntry } from "@shared/proxies/proxy";

export type ProxyAssignmentResult = {
  assigned: number;
  unused: number;
};

export type ProxyPoolSummary = {
  entries: ProxyPoolEntry[];
  total: number;
  free: number;
  assigned: number;
};

export type ProxyPoolImportResult = {
  added: number;
  duplicates: number;
  addedProxyIds: string[];
  pool: ProxyPoolSummary;
};

export type StoredProxyAssignmentResult = {
  assigned: number;
  unchanged: number;
  unavailable: number;
  pool: ProxyPoolSummary;
};

export type ProxySpeedTestResult = {
  proxyId: string;
  measuredAtMs: number;
  downloadedBytes: number;
  elapsedMs: number;
  downloadMbps: number | null;
  peakMbps: number | null;
  idleMs: number | null;
  loadedMs: number | null;
  rates: [number, number][];
  latencies: [number, number][];
  errorCode: string | null;
  historyUnavailable: boolean;
};

export type ProxyReputationSource = "spamhaus" | "abuseIpdb" | "crowdSec";
export type ProxyReputationLookup = {
  proxyId: string;
  source: ProxyReputationSource;
  ip: string;
  apiKey?: string;
};
export type ProxyReputationReport = {
  ip: string;
  source: ProxyReputationSource;
  checkedAtMs: number;
} & (
  | { kind: "range"; cidr: string | null; publishedAtMs: number; copyright: string }
  | { kind: "reports"; reports: number; reporters: number; lastReportMs: number | null; usage: string | null; isp: string | null }
  | { kind: "activity"; reputation: string; behaviors: string[]; firstSeenMs: number | null; lastSeenMs: number | null }
  | { kind: "error"; code: string }
);
