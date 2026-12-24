import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { join, resolve } from "node:path";
import { bunVersion, developmentEnv, root, scope } from "./environment.mjs";

const wantsBrowsers = process.argv.includes("--with-browsers");
const helpRequested = process.argv.includes("--help") || process.argv.includes("-h");

if (helpRequested) {
  console.log("Usage: bun run setup [--desktop | --hosted] [--with-browsers]");
  console.log("Install locked frontend and Rust dependencies for local development.");
  console.log("Add --with-browsers when Playwright Chromium is needed for e2e tests.");
  process.exit(0);
}

if (!process.versions.bun) {
  console.error("Run this setup with Bun: bun run setup");
  process.exit(1);
}

function commandAvailable(command, args, env) {
  const commandResult = spawnSync(command, args, {
    cwd: root,
    env,
    stdio: "ignore",
    windowsHide: true,
  });
  return !commandResult.error && commandResult.status === 0;
}

function windowsToolchainReady(env) {
  return [
    ["where.exe", ["cl.exe"]],
    ["where.exe", ["link.exe"]],
    ["where.exe", ["rc.exe"]],
    ["where.exe", ["cmake.exe"]],
    ["where.exe", ["ninja.exe"]],
  ].every(([command, args]) => commandAvailable(command, args, env));
}

function run(label, command, args, cwd, env) {
  console.log(`[setup] ${label}`);
  const processResult = spawnSync(command, args, {
    cwd,
    env,
    stdio: "inherit",
    windowsHide: true,
  });
  if (processResult.error) {
    throw new Error(`${label} failed: ${processResult.error.message}`);
  }
  if (processResult.status !== 0) {
    throw new Error(`${label} failed with exit code ${processResult.status ?? 1}`);
  }
}

const bun = process.execPath;
const cargo = process.platform === "win32" ? "cargo.exe" : "cargo";

try {
  const { desktop, frontends, rust } = scope(process.argv.slice(2), ["--with-browsers"]);
  if (process.versions.bun !== bunVersion) throw Error(`Use Bun ${bunVersion}, as pinned in .bun-version.`);
  let env = developmentEnv();
  if (process.platform === "win32" && !windowsToolchainReady(env)) {
    const workspaceSetup = resolve(root, "..", "scripts", "setup", "setup-development.ps1");
    if (!existsSync(workspaceSetup)) {
      throw new Error(
        "Windows native tools are missing. Install MSVC, Windows SDK, CMake, and Ninja " +
        "as described in docs/CONTRIBUTING.md, then run setup again. " +
        "Use the optional portable installer from the Zenith workspace.",
      );
    }

    run(
      "install portable Windows toolchain",
      "powershell.exe",
      [
        "-NoProfile",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
        workspaceSetup,
        "-SkipProjectDependencies",
      ],
      root,
      process.env,
    );
    env = developmentEnv();
    if (!windowsToolchainReady(env)) {
      throw new Error(
        "Portable Windows setup finished without cl.exe, link.exe, rc.exe, cmake.exe, and ninja.exe.",
      );
    }
  }

  run("check Bun", bun, ["--version"], root, env);
  run("check Rust", cargo, ["--version"], root, env);
  if (process.platform === "win32") {
    run("check MSVC", "cl.exe", [], root, env);
    run("check MSVC linker", "where.exe", ["link.exe"], root, env);
    run("check Windows SDK", "where.exe", ["rc.exe"], root, env);
    run("check CMake", "cmake.exe", ["--version"], root, env);
    run("check Ninja", "ninja.exe", ["--version"], root, env);
  }
  for (const dir of frontends) {
    run(`install ${dir}`, bun, ["install", "--frozen-lockfile"], join(root, dir), env);
  }
  for (const dir of rust) {
    const manifest = `${dir}/Cargo.toml`;
    run(`fetch ${manifest}`, cargo, ["fetch", "--locked", "--manifest-path", manifest], root, env);
  }

  if (wantsBrowsers) {
    const installed = new Set();
    for (const dir of frontends) {
      const cwd = join(root, dir);
      const version = (await Bun.file(join(cwd, "node_modules/@playwright/test/package.json")).json()).version;
      if (installed.has(version)) continue;
      run("install Playwright Chromium", bun, ["x", "--no-install", "playwright", "install", "chromium"], cwd, env);
      installed.add(version);
    }
  }

  console.log(`[setup] ready — run bun run ${desktop ? "dev" : "dev:hosted"}.`);
} catch (error) {
  console.error(`[setup] ${error instanceof Error ? error.message : String(error)}`);
  if (error instanceof Error && error.message.includes("Rust")) {
    console.error("Install Rust with rustup, then run setup again.");
  }
  process.exit(1);
}
