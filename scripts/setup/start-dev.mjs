import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { join } from "node:path";
import { repoRoot } from "../lib/rust-env.mjs";

const root = repoRoot();
const setupScript = join(root, "scripts", "setup", "setup-dev.mjs");
const tauriScript = join(root, "scripts", "build", "tauri-dev.mjs");
const wantsBrowsers = process.argv.includes("--with-browsers");
const wantsWatch = process.argv.includes("--watch");
const helpRequested = process.argv.includes("--help") || process.argv.includes("-h");

if (helpRequested) {
  console.log("Usage: bun scripts/setup/start-dev.mjs [--with-browsers] [--watch]");
  console.log("Prepare missing Desktop dependencies, then start the app. Use setup after lockfile changes.");
  console.log("Add --with-browsers when Playwright Chromium is needed for e2e tests.");
  console.log("Rust auto-restart is off by default. --watch enables restarts and interrupts active requests.");
  process.exit(0);
}

if (!process.versions.bun) {
  console.error("Run this script with Bun: bun scripts/setup/start-dev.mjs");
  process.exit(1);
}

function run(label, script, args = []) {
  if (!existsSync(script)) {
    console.error(`[dev] ${label} script is missing: ${script}`);
    process.exit(1);
  }

  console.log(`[dev] ${label}`);
  const processResult = spawnSync(process.execPath, [script, ...args], {
    cwd: root,
    env: process.env,
    stdio: "inherit",
    windowsHide: true,
  });

  if (processResult.error) {
    console.error(`[dev] ${label} failed: ${processResult.error.message}`);
    process.exit(1);
  }
  if (processResult.status !== 0) {
    process.exit(processResult.status ?? 1);
  }
}

if (process.argv.slice(2).some(arg => !["--watch", "--with-browsers"].includes(arg))) {
  console.error("[dev] Unknown option. See --help.");
  process.exit(2);
}
if (wantsBrowsers || ["@tauri-apps/cli/tauri.js", "vite/package.json"].some(file =>
  !existsSync(join(root, "desktop/frontend/node_modules", file)))) {
  run("install dependencies", setupScript, ["--desktop", ...(wantsBrowsers ? ["--with-browsers"] : [])]);
}
run("start Relay", tauriScript, wantsWatch ? ["--watch"] : []);
