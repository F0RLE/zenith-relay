import { join } from "node:path";
export { assertSafeCleanupPaths } from "../lib/safe-paths.mjs";

export function incrementalArtifactPaths(repositoryRoot) {
  return [
    join(repositoryRoot, "desktop", "src-tauri", "target", "debug", "incremental"),
    join(repositoryRoot, "crates", "relay-core", "target", "debug", "incremental"),
    join(repositoryRoot, "hosted", "server", "target", "debug", "incremental"),
    join(repositoryRoot, "hosted", "worker", "target", "debug", "incremental"),
  ];
}

/** Resolve only Relay artifacts; the caller's working directory is irrelevant. */
export function artifactPathsToClean(repositoryRoot, includeAllArtifacts = false) {
  const desktopFrontendRoot = join(repositoryRoot, "desktop", "frontend");
  const webPreviewRoot = join(repositoryRoot, "hosted", "web");
  const frontendBuildPaths = [
    join(desktopFrontendRoot, ".build"),
    join(desktopFrontendRoot, "dist"),
    join(webPreviewRoot, "dist"),
    join(repositoryRoot, ".build", "dev-web"),
  ];
  if (!includeAllArtifacts) return frontendBuildPaths;
  return [
    ...frontendBuildPaths,
    join(desktopFrontendRoot, "test-results"),
    join(desktopFrontendRoot, "playwright-report"),
    join(desktopFrontendRoot, "output", "playwright"),
    join(webPreviewRoot, "test-results"),
    join(webPreviewRoot, "playwright-report"),
    join(repositoryRoot, "desktop", "src-tauri", "target"),
    join(repositoryRoot, "desktop", "src-tauri", "gen", "schemas"),
    join(repositoryRoot, "crates", "relay-core", "target"),
    join(repositoryRoot, "hosted", "server", "target"),
    join(repositoryRoot, "hosted", "worker", "target"),
    join(repositoryRoot, ".build", "desktop"),
    join(repositoryRoot, ".build", "rust", "msbuild-temp"),
  ];
}
