import { spawnSync } from "node:child_process";
import { statSync } from "node:fs";
import { join } from "node:path";
import { repoRoot, withZenithRustEnv } from "../lib/rust-env.mjs";
import { acquireActivity } from "../lib/activity.mjs";

export function cargoArguments(args) {
  return args[0] === "agent-check"
    ? ["check", "--workspace", "--all-targets", "--locked", "--message-format=short", ...args.slice(1)]
    : args;
}

function checkLocalCache(args) {
  if (process.platform !== "win32" || !["check", "test", "build", "clippy", "run"].includes(args[0])) return;
  if (args.includes("--help") || args.includes("-h") || process.env.CI) return;
  const root = repoRoot();
  try {
    const config = statSync(join(root, ".build", "rust-cache-budget-gib"), { throwIfNoEntry: false });
    if (!config?.isFile() || Date.now() - config.mtimeMs < 3600_000) return;
    const result = spawnSync("pwsh.exe", [
      "-NoProfile", "-NonInteractive", "-File", join(root, "scripts/maintenance/rust-cache.ps1"), "-Apply",
    ], { cwd: root, windowsHide: true, stdio: "inherit" });
    if (result.status !== 0) console.warn(`[cargo] Cache check incomplete: ${result.error?.message ?? result.status}; continuing build.`);
  } catch (error) {
    console.warn(`[cargo] Cache check skipped: ${error.message}`);
  }
}

if (import.meta.main) {
  const cargoArgs = cargoArguments(process.argv.slice(2));
  if (cargoArgs.length === 0) {
    console.error("Usage: bun scripts/build/cargo.mjs <agent-check | cargo arguments>");
    process.exit(2);
  }

  if (!cargoArgs.includes("--help") && !cargoArgs.includes("-h")) acquireActivity("cargo");
  checkLocalCache(cargoArgs);
  const command = process.platform === "win32" ? "cargo.exe" : "cargo";
  const cargoResult = spawnSync(command, cargoArgs, {
    cwd: repoRoot(),
    env: withZenithRustEnv(),
    shell: false,
    stdio: "inherit",
    windowsHide: true,
  });

  if (cargoResult.error) {
    console.error(`[cargo] ${cargoResult.error.message}`);
    process.exit(1);
  }

  process.exit(cargoResult.status ?? 1);
}
