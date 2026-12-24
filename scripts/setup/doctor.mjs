import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { join } from "node:path";
import { toolOnPath } from "../lib/rust-env.mjs";
import { bunVersion, developmentEnv, executable, localTools, root, rustVersion, scope, windows } from "./environment.mjs";

function diagnose(args) {
  const { frontends, desktop, hosted } = scope(args, ["--json", "--verify"]);
  const env = developmentEnv(true);
  const checks = [];
  const check = (name, found, hint, required = true) => {
    checks.push({ name, ok: Boolean(found), required, ...(!found && { hint }) });
  };
  const tool = name => toolOnPath(env, executable(name));
  check(`Bun ${bunVersion}`, process.versions.bun === bunVersion, `Using ${process.versions.bun}; select the pinned Bun.`);
  check("Git", tool("git"), "Install Git or load the workspace tool environment.");
  // Listing installed toolchains does not provision a missing override.
  const rust = spawnSync("rustup", ["toolchain", "list"], { env, cwd: root, encoding: "utf8", windowsHide: true });
  check(`Rust ${rustVersion}`, rust.status === 0 && rust.stdout.split(/\r?\n/).some(s => s.startsWith(`${rustVersion}-`)),
    "Run rustup toolchain install in the checkout.");
  check("Cargo", tool("cargo"), "Load Cargo on PATH.");
  if (windows) {
    for (const name of ["cl", "link", "rc", "cmake", "ninja", ...(hosted ? ["nasm", "nmake"] : [])]) {
      check(name, tool(name), "Load Visual Studio Build Tools, Windows SDK and the native build tools.");
    }
    if (hosted) check("Perl", env.OPENSSL_SRC_PERL ? existsSync(env.OPENSSL_SRC_PERL) : tool("perl"), "Configure OPENSSL_SRC_PERL for Hosted.");
  } else if (process.platform === "linux") {
    const names = [...(desktop ? ["webkit2gtk-4.1", "gtk+-3.0", "librsvg-2.0"] : []), ...(hosted ? ["openssl"] : [])];
    for (const name of names) check(name, spawnSync("pkg-config", ["--exists", name], { env }).status === 0, `Install pkg-config and ${name} headers.`);
  } else if (process.platform === "darwin") check("Xcode command line tools", spawnSync("xcode-select", ["-p"]).status === 0, "Run xcode-select --install.");
  for (const dir of frontends) {
    check(`${dir} dependencies`, existsSync(join(root, dir, "node_modules/vite/package.json")), "Run bun run setup.");
    if (args.includes("--verify")) {
      let installed = false;
      try {
        const { chromium } = require(join(root, dir, "node_modules/playwright-core"));
        installed = existsSync(chromium.executablePath());
      } catch { /* Missing or incomplete locked install. */ }
      check(`${dir} Chromium`, installed, "Run bun run setup:browsers.");
    }
  }
  if (hosted) {
    const { pg, caddy } = localTools(env);
    check("Local PostgreSQL", pg, "Set RELAY_TEST_PG_BIN to an absolute PostgreSQL bin directory.");
    check("Local HTTPS", caddy, "Set RELAY_TEST_CADDY to the Caddy executable or put it on PATH.");
  }
  check("Dependency audits", tool("cargo-audit"), "Full verify requires cargo-audit and network access.", args.includes("--verify"));
  const ok = checks.every(item => item.ok || !item.required);
  if (args.includes("--json")) console.log(JSON.stringify({ ok, checks }));
  else for (const item of checks) console.log(`[${item.ok ? "ok" : item.required ? "missing" : "optional"}] ${item.name}${item.ok ? "" : `: ${item.hint}`}`);
  return ok ? 0 : 1;
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  try {
    if (args.includes("--help") || args.includes("-h")) console.log("Usage: bun run doctor [--desktop | --hosted] [--verify] [--json]\nInspect prerequisites without installing or launching anything.");
    else process.exitCode = diagnose(args);
  } catch (error) { console.error(`[doctor] ${error.message}`); process.exitCode = 2; }
}
