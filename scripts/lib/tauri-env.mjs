import { existsSync } from "node:fs";
import { join } from "node:path";
import { repoRoot } from "./rust-env.mjs";

export function tauriInvocation(args) {
  const localCli = join(repoRoot(), "desktop", "frontend", "node_modules", "@tauri-apps", "cli", "tauri.js");

  if (existsSync(localCli)) {
    return {
      command: process.execPath,
      args: [localCli, ...args],
      shell: false,
    };
  }

  return {
    command: process.platform === "win32" ? "tauri.cmd" : "tauri",
    args,
    shell: process.platform === "win32",
  };
}

export function usesDefaultWindowsReleaseOutput(args, platform = process.platform, env = process.env) {
  if (platform !== "win32" || env.CARGO_TARGET_DIR || env.CARGO_BUILD_TARGET || env.CARGO_BUILD_TARGET_DIR) {
    return false;
  }
  // Alternate builds may succeed without updating the executable this marker belongs to.
  const nonDefaultOptions = ["--help", "--version", "--debug", "--target", "--config", "--runner", "--"];
  return !args.some((argument) =>
    nonDefaultOptions.includes(argument.split("=", 1)[0]) || /^-v*[hVdtrc]/.test(argument),
  );
}
