import { describe, expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { isAbsolute, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { artifactPathsToClean, assertSafeCleanupPaths, incrementalArtifactPaths } from "./artifact-paths.mjs";
import { acquireActivity } from "../lib/activity.mjs";

describe("build artifact cleanup scope", () => {
  const root = resolve("synthetic-workspace", "zenith-relay");

  test("default cleanup targets Desktop and web builds regardless of invocation directory", () => {
    expect(artifactPathsToClean(root)).toEqual([
      join(root, "desktop/frontend", ".build"), join(root, "desktop/frontend", "dist"), join(root, "hosted/web", "dist"),
      join(root, ".build", "dev-web"),
    ]);
  });

  test("full cleanup never resolves a path outside this repository", () => {
    const paths = artifactPathsToClean(root, true);
    expect(paths).toHaveLength(16);
    expect(new Set(paths).size).toBe(paths.length);
    for (const path of paths) {
      const withinRepository = relative(root, path);
      expect(isAbsolute(path)).toBe(true);
      expect(isAbsolute(withinRepository)).toBe(false);
      expect(withinRepository.startsWith("..")).toBe(false);
      expect(withinRepository).not.toBe("");
    }
    expect(paths).toContain(join(root, "crates", "relay-core", "target"));
    expect(paths).toContain(join(root, "desktop/src-tauri", "target"));
    expect(paths).toContain(join(root, "hosted/server", "target"));
    expect(paths).toContain(join(root, "hosted/worker", "target"));
    expect(paths).toContain(join(root, "hosted/web", "test-results"));
    expect(paths).toContain(join(root, "hosted/web", "playwright-report"));
    expect(paths).toContain(join(root, ".build", "desktop"));
    expect(paths).toContain(join(root, ".build", "rust", "msbuild-temp"));
  });

  test("help and unknown options exit before cleanup", () => {
    const script = fileURLToPath(new URL("./clean.mjs", import.meta.url));
    for (const [option, status] of [["--help", 0], ["--not-a-cleanup-option", 2]]) {
      const result = spawnSync(process.execPath, [script, option], { encoding: "utf8", windowsHide: true });
      expect(result.status).toBe(status);
    }
  });

  test("incremental cleanup keeps dependencies, executables, frontend builds and user data", () => {
    const paths = incrementalArtifactPaths(root);
    expect(paths).toEqual([
      join(root, "desktop/src-tauri", "target", "debug", "incremental"),
      join(root, "crates", "relay-core", "target", "debug", "incremental"),
      join(root, "hosted/server", "target", "debug", "incremental"),
      join(root, "hosted/worker", "target", "debug", "incremental"),
    ]);
    expect(() => assertSafeCleanupPaths(root, paths, () => ({
      isSymbolicLink: () => false, isDirectory: () => true,
    }))).not.toThrow();
  });

  test("conflicting cleanup modes exit before touching artifacts", () => {
    const script = fileURLToPath(new URL("./clean.mjs", import.meta.url));
    for (const flags of [["--all", "--incremental"], ["--worker", "--all"], ["--incremental", "--worker"]]) {
      const result = spawnSync(process.execPath, [script, ...flags], { encoding: "utf8", windowsHide: true });
      expect(result.status).toBe(2);
      expect(result.stderr).toContain("Choose either --all, --incremental or --worker");
    }
  });

  test("full cleanup includes browser captures without removing all output or documentation images", () => {
    const paths = artifactPathsToClean(root, true);
    expect(paths).toContain(join(root, "desktop/frontend", "output", "playwright"));
    expect(paths).not.toContain(join(root, "desktop/frontend", "output"));
    expect(paths).not.toContain(join(root, "docs", "screenshots"));
  });

  test("full cleanup removes permission schemas without deleting other gen contents", () => {
    const paths = artifactPathsToClean(root, true);
    expect(paths).toContain(join(root, "desktop/src-tauri", "gen", "schemas"));
    expect(paths).not.toContain(join(root, "desktop/src-tauri", "gen"));
    expect(paths).not.toContain(join(root, "gen"));
  });

  test("full cleanup preserves exports, tool caches and build worktrees", () => {
    const paths = artifactPathsToClean(root, true);
    for (const protectedPath of [
      join(root, ".build", "output"), join(root, ".build", "ci-tool-cache"),
      join(root, ".build", "release-check"), join(root, ".dev-data", "dev"), join(root, ".build", "activity"),
    ]) {
      for (const path of paths) {
        const withinTarget = relative(path, protectedPath);
        expect(withinTarget === "" || (!isAbsolute(withinTarget) && !withinTarget.startsWith(".."))).toBe(false);
      }
    }
  });
});

describe("cleanup path safety", () => {
  test("nested builds may overlap but cannot race cleanup in either order", () => {
    const temp = mkdtempSync(join(tmpdir(), "relay-activity-"));
    const releases = [];
    try {
      releases.push(acquireActivity("verify", temp), acquireActivity("cargo", temp));
      expect(() => acquireActivity("clean", temp)).toThrow("in progress");
      releases.pop()();
      expect(() => acquireActivity("clean", temp)).toThrow("in progress");
      releases.pop()();
      releases.push(acquireActivity("clean", temp));
      expect(() => acquireActivity("dev", temp)).toThrow("Cleanup in progress");
      expect(() => acquireActivity("clean", temp)).toThrow("locked");
    } finally {
      for (const release of releases) release();
      rmSync(temp, { recursive: true });
    }
  });

  const repositoryRoot = resolve("synthetic-workspace", "zenith-relay");
  const directoryMetadata = { isSymbolicLink: () => false, isDirectory: () => true };

  test("inspects every target and ancestor without deleting anything", () => {
    const inspectedPaths = [];
    const artifactPaths = artifactPathsToClean(repositoryRoot, true);
    assertSafeCleanupPaths(repositoryRoot, artifactPaths, (path) => {
      inspectedPaths.push(path);
      return directoryMetadata;
    });
    for (const path of artifactPaths) expect(inspectedPaths).toContain(path);
    expect(inspectedPaths).toContain(repositoryRoot);
    expect(inspectedPaths).toContain(join(repositoryRoot, "desktop/frontend", "output"));
  });

  test.each(["", "hosted", "hosted/web", join("hosted/web", "dist")])("rejects a linked root, parent or target: %s", (linkedRelativePath) => {
    const linkedPath = join(repositoryRoot, linkedRelativePath);
    expect(() => assertSafeCleanupPaths(repositoryRoot, [join(repositoryRoot, "hosted/web", "dist")], (path) => ({
      ...directoryMetadata,
      isSymbolicLink: () => path === linkedPath,
    }))).toThrow("Refusing cleanup through a link or non-directory");
  });

  test("a missing target does not hide a linked parent", () => {
    const artifactPath = join(repositoryRoot, "hosted/web", "dist");
    expect(() => assertSafeCleanupPaths(repositoryRoot, [artifactPath], (path) => {
      if (path === artifactPath) throw Object.assign(new Error("missing"), { code: "ENOENT" });
      return { ...directoryMetadata, isSymbolicLink: () => path === join(repositoryRoot, "hosted/web") };
    })).toThrow("Refusing cleanup through a link or non-directory");
  });

  test("missing directories remain safe to skip", () => {
    expect(() => assertSafeCleanupPaths(repositoryRoot, artifactPathsToClean(repositoryRoot, true), () => {
      throw Object.assign(new Error("missing"), { code: "ENOENT" });
    })).not.toThrow();
  });

  test("metadata errors abort cleanup rather than treating the path as absent", () => {
    expect(() => assertSafeCleanupPaths(repositoryRoot, artifactPathsToClean(repositoryRoot), () => {
      throw Object.assign(new Error("metadata unavailable"), { code: "EACCES" });
    })).toThrow("metadata unavailable");
  });

  test("a file at an artifact path is not deleted as a directory", () => {
    const artifactPath = join(repositoryRoot, "desktop/frontend", "dist");
    expect(() => assertSafeCleanupPaths(repositoryRoot, [artifactPath], (path) => ({
      ...directoryMetadata,
      isDirectory: () => path !== artifactPath,
    }))).toThrow("Refusing cleanup through a link or non-directory");
  });

  test.each([repositoryRoot, resolve(repositoryRoot, ".."), resolve(repositoryRoot, "..", "other", "dist")])("rejects the repository itself or an outside target: %s", (path) => {
    expect(() => assertSafeCleanupPaths(repositoryRoot, [path], () => directoryMetadata))
      .toThrow("Refusing cleanup outside the repository");
  });
});
