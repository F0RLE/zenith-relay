import type { ProxyPoolEntry } from "../../../../../../../shared/frontend/proxy";
export type { ProxyCheckResult, ProxyPoolEntry } from "../../../../../../../shared/frontend/proxy";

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
  downloadedBytes: number;
  elapsedMs: number;
  downloadMbps: number | null;
  errorCode: string | null;
};
