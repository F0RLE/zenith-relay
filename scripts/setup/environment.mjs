import { readFileSync, statSync } from "node:fs";
import { dirname, isAbsolute, join } from "node:path";
import { repoRoot, toolOnPath, withZenithRustEnv } from "../lib/rust-env.mjs";

export const root = repoRoot();
export const windows = process.platform === "win32";
export const executable = name => windows ? `${name}.exe` : name;
export const bunVersion = readFileSync(join(root, ".bun-version"), "utf8").trim();
export const rustVersion = Bun.TOML.parse(readFileSync(join(root, "rust-toolchain.toml"), "utf8")).toolchain.channel;

export function scope(args, allowed = []) {
  for (const arg of args) {
    if (!["--desktop", "--hosted", ...allowed].includes(arg)) throw Error(`Unknown option: ${arg}`);
  }
  if (args.includes("--desktop") && args.includes("--hosted")) throw Error("Omit both selectors to prepare both products.");
  const desktop = !args.includes("--hosted"), hosted = !args.includes("--desktop");
  return {
    desktop, hosted,
    frontends: [...(desktop ? ["desktop/frontend"] : []), ...(hosted ? ["hosted/web"] : [])],
    rust: ["crates/relay-core", ...(desktop ? ["desktop/src-tauri"] : []), ...(hosted ? ["hosted/server", "hosted/worker"] : [])],
  };
}

export function developmentEnv(inspect = false) {
  return withZenithRustEnv(process.env, { inspect });
}

export function localTools(env) {
  const isFile = path => path && isAbsolute(path) && statSync(path, { throwIfNoEntry: false })?.isFile();
  const home = env.DEVELOPMENT_HOME ?? (env.USERPROFILE && join(env.USERPROFILE, "Development"));
  const postgres = toolOnPath(env, executable("initdb"));
  const bin = env.RELAY_TEST_PG_BIN || (postgres && dirname(postgres))
    || (windows && home && join(home, "zenith-test-postgres-18", "pgsql", "bin"));
  const caddy = env.RELAY_TEST_CADDY || toolOnPath(env, executable("caddy"))
    || (windows && process.arch === "x64" && join(root, ".build/hosted-build-tools/caddy-2.11.9-windows-amd64/caddy.exe"));
  return {
    pg: bin && isAbsolute(bin) && ["initdb", "psql", "pg_ctl", "postgres"].every(name => isFile(join(bin, executable(name)))) ? bin : null,
    caddy: isFile(caddy) ? caddy : null,
  };
}
