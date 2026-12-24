import { describe, expect, test } from "bun:test";
import { refreshSourceCatalogs, requireCompleteSourceCatalog, sourceRefreshFailure } from "@/features/relay/hooks/sourceRefresh";

describe("source catalog refresh", () => {
  test("single-source pool actions reject incomplete refreshes and preserve manual lists", async () => {
    for (const status of ["failed", "partial", "complete", "manual"] as const) {
      const report = await refreshSourceCatalogs({
        mode: "local", sources: [{ id: "synthetic", secretAvailable: true }],
        executor: { testLocal: async (sourceId) => ({
          sourceId, status, addedModels: 0, removedModels: 0,
          catalogIssue: { status: 403, code: "models_forbidden", protocol: "messages", partial: status === "partial" },
        }) },
      });
      const check = () => requireCompleteSourceCatalog(report);
      if (status === "failed" || status === "partial") {
        expect(check).toThrow();
        expect(report.catalogIssue).toMatchObject({ status: 403, protocol: "messages" });
      } else expect(check).not.toThrow();
    }
  });
  test("refreshes local sources sequentially and isolates individual failures", async () => {
    const events: string[] = [];
    const report = await refreshSourceCatalogs({
      mode: "local",
      sources: [
        { id: "first", secretAvailable: true },
        { id: "unavailable", secretAvailable: false },
        { id: "second", secretAvailable: true },
      ],
      executor: {
        testLocal: async (id) => {
          events.push(`start:${id}`);
          await Promise.resolve();
          events.push(`end:${id}`);
          if (id === "second") throw new Error("source unavailable");
          return { sourceId: id, status: "complete", addedModels: 2, removedModels: 1 };
        },
      },
    });

    expect(events).toEqual(["start:first", "end:first", "start:second", "end:second"]);
    expect(report).toEqual({ refreshed: 1, partial: 0, failed: 1, statsFailed: 0, skipped: 1, addedModels: 2, removedModels: 1 });
    expect(sourceRefreshFailure(report)).toBe("source_refresh_partial");
  });

  test("Hosted cannot contact local source credentials", async () => {
    const calls: string[] = [];
    const report = await refreshSourceCatalogs({
      mode: "hosted",
      sources: [{ id: "local-source", secretAvailable: true }],
      executor: {
        testLocal: async (id) => {
          calls.push(`local:${id}`);
          return { sourceId: id, status: "complete", addedModels: 0, removedModels: 0 };
        },
      },
    });

    expect(calls).toEqual([]);
    expect(report).toEqual({ refreshed: 0, partial: 0, failed: 1, statsFailed: 0, skipped: 0, addedModels: 0, removedModels: 0 });
    expect(sourceRefreshFailure(report)).toBe("source_model_discovery_failed");
  });

  test("delegates a single source through the same mode policy as bulk refresh", async () => {
    const calls: string[] = [];
    await refreshSourceCatalogs({
      mode: "local", sources: [{ id: "source-1", secretAvailable: true }],
      executor: {
        testLocal: async (id) => {
          calls.push(`local:${id}`);
          return { sourceId: id, status: "complete", addedModels: 0, removedModels: 0 };
        },
      },
    });
    expect(calls).toEqual(["local:source-1"]);
  });

  test("retains committed model changes while reporting partial catalog or balance failures", async () => {
    const report = await refreshSourceCatalogs({
      mode: "local",
      sources: ["partial", "balance", "failed", "manual"].map((id) => ({ id, secretAvailable: true })),
      executor: {
        testLocal: async (id) => {
          if (id === "partial") return { sourceId: id, status: "partial", addedModels: 2, removedModels: 1 };
          if (id === "balance") return { sourceId: id, status: "complete", addedModels: 1, removedModels: 0, statsFailed: true };
          return { sourceId: id, status: id === "manual" ? "manual" : "failed", addedModels: 0, removedModels: 0 };
        },
      },
    });
    expect(report).toEqual({ refreshed: 1, partial: 1, failed: 1, statsFailed: 1, skipped: 1, addedModels: 3, removedModels: 1 });
    expect(sourceRefreshFailure(report)).toBe("source_refresh_partial");
  });

  test("unchanged successful catalogs report zero model changes", async () => {
    const report = await refreshSourceCatalogs({
      mode: "local",
      sources: [{ id: "same", secretAvailable: true }],
      executor: { testLocal: async (sourceId) => ({ sourceId, status: "complete", addedModels: 0, removedModels: 0 }) },
    });
    expect(report).toEqual({ refreshed: 1, partial: 0, failed: 0, statsFailed: 0, skipped: 0, addedModels: 0, removedModels: 0 });
    expect(sourceRefreshFailure(report)).toBeNull();
  });

  test("manual catalogs still report balance failures", async () => {
    const report = await refreshSourceCatalogs({
      mode: "local", sources: [{ id: "manual", secretAvailable: true }],
      executor: { testLocal: async (sourceId) => ({ sourceId, status: "manual", addedModels: 0, removedModels: 0, statsFailed: true }) },
    });
    expect(report).toMatchObject({ refreshed: 0, partial: 0, failed: 0, statsFailed: 1, skipped: 1 });
    expect(sourceRefreshFailure(report)).toBe("source_stats_unavailable");
  });

  test("a partial catalog and a failed balance read on the same source remain independent", async () => {
    const report = await refreshSourceCatalogs({
      mode: "local", sources: [{ id: "mixed", secretAvailable: true }],
      executor: { testLocal: async (sourceId) => ({ sourceId, status: "partial", addedModels: 1, removedModels: 1, statsFailed: true }) },
    });
    expect(report).toEqual({ refreshed: 0, partial: 1, failed: 0, statsFailed: 1, skipped: 0, addedModels: 1, removedModels: 1 });
    expect(sourceRefreshFailure(report)).toBe("source_refresh_partial");
  });
});
