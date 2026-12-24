import type { RelayMode, SourceSummary } from "../api/types";
import type { SourceCatalogRefresh } from "../api/types/source";

export type SourceRefreshReport = {
  refreshed: number;
  partial: number;
  failed: number;
  statsFailed: number;
  skipped: number;
  addedModels: number;
  removedModels: number;
  catalogIssue?: SourceCatalogRefresh["catalogIssue"];
};

export type SourceRefreshResult = SourceCatalogRefresh & { statsFailed?: boolean };

export type SourceRefreshExecutor = {
  testLocal: (sourceId: string) => Promise<SourceRefreshResult>;
};

export type SourceRefreshInput = {
  mode: RelayMode;
  sources: ReadonlyArray<Pick<SourceSummary, "id" | "secretAvailable">>;
  executor: SourceRefreshExecutor;
};

export function sourceRefreshFailure({ partial, refreshed, failed, statsFailed }: SourceRefreshReport) {
  if (partial || (refreshed && failed)) return "source_refresh_partial";
  if (failed) return "source_model_discovery_failed";
  if (statsFailed) return "source_stats_unavailable";
  return null;
}

export function requireCompleteSourceCatalog(report: SourceRefreshReport) {
  const code = sourceRefreshFailure(report);
  if (code) throw { code, status: report.catalogIssue?.status, route: report.catalogIssue?.protocol };
}

/** Refresh source catalogs in a deterministic order and classify each result. */
export async function refreshSourceCatalogs({ mode, sources, executor }: SourceRefreshInput): Promise<SourceRefreshReport> {
  let refreshed = 0;
  let partial = 0;
  let failed = 0;
  let statsFailed = 0;
  let skipped = 0;
  let addedModels = 0;
  let removedModels = 0;
  let catalogIssue: SourceCatalogRefresh["catalogIssue"];

  // Discovery rebuilds shared runtime metadata; serialize it so a slower
  // source cannot overwrite the catalog produced by a later source.
  for (const source of sources) {
    if (!source.secretAvailable) {
      skipped += 1;
      continue;
    }
    if (mode !== "local") {
      failed += 1;
      continue;
    }
    try {
      const result = await executor.testLocal(source.id);
      if (sources.length === 1) catalogIssue = result.catalogIssue;
      addedModels += result.addedModels;
      removedModels += result.removedModels;
      if (result.statsFailed) statsFailed += 1;
      if (result.status === "manual") skipped += 1;
      else if (result.status === "partial") partial += 1;
      else if (result.status !== "complete") failed += 1;
      else refreshed += 1;
    } catch (cause) {
      if (sources.length === 1) throw cause;
      failed += 1;
    }
  }

  return { refreshed, partial, failed, statsFailed, skipped, addedModels, removedModels, catalogIssue };
}
