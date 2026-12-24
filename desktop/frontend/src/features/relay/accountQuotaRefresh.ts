import { relayCommands } from "./api/commands";
import type { RelayMode } from "./api/types";

export type AccountQuotaRefreshReport = {
  succeeded: number;
  skipped: number;
  failed: number;
};

type LocalQuotaRefreshResult = {
  status: "succeeded" | "skipped" | "failed";
};

export type AccountQuotaRefreshExecutor = {
  refreshOneLocal: typeof relayCommands.refreshAccountQuota;
  refreshAllLocal: () => Promise<readonly LocalQuotaRefreshResult[]>;
};

const relayAccountQuotaRefreshExecutor: AccountQuotaRefreshExecutor = {
  refreshOneLocal: relayCommands.refreshAccountQuota,
  refreshAllLocal: relayCommands.refreshAccountQuotas,
};

/** Refreshes one account through the runtime that owns its credential. */
export async function refreshOneAccountQuota(
  mode: RelayMode,
  accountId: string,
  executor: AccountQuotaRefreshExecutor = relayAccountQuotaRefreshExecutor,
) {
  if (mode !== "local") throw new Error("Account quotas require the local pool");
  const { quota, modelsUpdated } = await executor.refreshOneLocal(accountId);
  if (quota.status === "failed") throw { code: "quota_refresh_failed" };
  if (!modelsUpdated) throw { code: "account_models_refresh_failed" };
  return quota.status;
}

/** Refreshes local account quotas and normalizes the report. */
export async function refreshAllAccountQuotas(
  mode: RelayMode,
  executor: AccountQuotaRefreshExecutor = relayAccountQuotaRefreshExecutor,
): Promise<AccountQuotaRefreshReport> {
  if (mode !== "local") throw new Error("Account quotas require the local pool");
  const results = await executor.refreshAllLocal();
  return {
    succeeded: results.filter((result) => result.status === "succeeded").length,
    skipped: results.filter((result) => result.status === "skipped").length,
    failed: results.filter((result) => result.status === "failed").length,
  };
}
