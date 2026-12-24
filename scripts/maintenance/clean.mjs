import { existsSync, lstatSync, readdirSync, rmSync } from "node:fs";
import { join, relative } from "node:path";
import { acquireActivity } from "../lib/activity.mjs";
import { artifactPathsToClean, assertSafeCleanupPaths, incrementalArtifactPaths } from "./artifact-paths.mjs";
import { repoRoot } from "../lib/rust-env.mjs";

const cliArgs = process.argv.slice(2);
if (cliArgs.some((argument) => argument === "--help" || argument === "-h")) {
  console.log("Usage: bun run clean [--all | --incremental | --worker] [--size] [--apply]");
  console.log("Preview by default. --apply removes listed builds. --all includes the locally built release executable.");
  console.log("--incremental removes only Rust incremental caches, keeping dependencies and release builds.");
  process.exit(0);
}
if (cliArgs.some((argument) => !["--all", "--incremental", "--worker", "--size", "--apply"].includes(argument))) {
  console.error("Unknown cleanup option. Use --help for usage.");
  process.exit(2);
}
const includeAllArtifacts = cliArgs.includes("--all");
const incrementalOnly = cliArgs.includes("--incremental");
const worker = cliArgs.includes("--worker");
if ([includeAllArtifacts, incrementalOnly, worker].filter(Boolean).length > 1) {
  console.error("Choose either --all, --incremental or --worker.");
  process.exit(2);
}
const repositoryRoot = repoRoot();
const artifactPaths = worker ? [join(repositoryRoot, "hosted/worker/target")] : incrementalOnly
  ? incrementalArtifactPaths(repositoryRoot)
  : artifactPathsToClean(repositoryRoot, includeAllArtifacts);
function bytes(dir) {
  let size = 0;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.isSymbolicLink()) continue;
    const item = join(dir, entry.name);
    size += entry.isDirectory() ? bytes(item) : lstatSync(item).size;
  }
  return size;
}

const apply = cliArgs.includes("--apply");
const release = apply && acquireActivity("clean");
try {
  assertSafeCleanupPaths(repositoryRoot, artifactPaths);
  const present = artifactPaths.filter(path => existsSync(path));
  console.log(apply ? "Removing build artifacts:" : "Preview only; use --apply to remove:");
  for (const path of present) {
    const size = cliArgs.includes("--size") ? ` · ${(bytes(path) / 1048576).toFixed(1)} MiB` : "";
    console.log(`  ${relative(repositoryRoot, path)}${size}`);
  }
  if (!present.length) console.log("  Nothing to clean.");
  if (apply) for (const path of present) {
    assertSafeCleanupPaths(repositoryRoot, [path]);
    rmSync(path, { recursive: true, force: true });
  }
} finally { if (release) release(); }
