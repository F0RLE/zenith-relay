import { execFileSync, spawnSync } from "node:child_process";

process.chdir(execFileSync("git", ["rev-parse", "--show-toplevel"], { encoding: "utf8" }).trim());

const ignore = [
  "**/tests/**",
  "**/tests.rs",
  "**/*_test.rs",
  "**/node_modules/**",
  "**/.build/**",
  "**/protocol/management.rs",
  "**/protocol/management/account.rs",
  "**/app/account_runtime.rs",
  "**/store/usage.rs",
  "**/store/usage/**",
  "**/local_pool/commands/automations.rs",
  "**/local_pool/state.rs",
  "**/local_pool/store.rs",
  "**/store/migrations.rs",
  "**/local_pool/store/telemetry_db/migrations.rs",
  "**/local_pool/store/telemetry_db/migrations/**",
  "**/usage_writer.rs",
].join(",");

function resolveBaseRef() {
  const requested = process.argv.slice(2).find((arg) => arg && !arg.startsWith("-"));
  if (requested) return requested;
  if (process.env.GITHUB_EVENT_NAME === "pull_request" && process.env.GITHUB_BASE_REF) {
    return `origin/${process.env.GITHUB_BASE_REF}`;
  }
  if (process.env.GITHUB_EVENT_NAME === "push") return "HEAD^";
  return "HEAD";
}

function run(command, args) {
  const result = spawnSync(command, args, { stdio: "inherit" });
  if (result.error) {
    console.error(result.error.message);
    process.exit(1);
  }
  if (result.status !== 0) process.exit(result.status ?? 1);
}

const baseRef = resolveBaseRef();
const verify = spawnSync("git", ["rev-parse", "--verify", "--quiet", `${baseRef}^{commit}`], {
  encoding: "utf8",
});
if (verify.status !== 0) {
  console.error(`Duplicate-code check requires a valid base ref, got '${baseRef}'.`);
  process.exit(1);
}

// Don't refresh the registry for every language when the pinned tool is
// already available. A clean runner still gets the same exact version.
const version = "5.3.1";
const tool = ["--ignore-scripts", `jscpd@${version}`];
const offline = ["x", "--bun", "--no-install", ...tool];
const cached = spawnSync(process.execPath, [...offline, "--version"], { encoding: "utf8", windowsHide: true });
const launcher = cached.status === 0 && cached.stdout.trim() === `jscpd ${version}`
  ? offline : ["x", "--bun", ...tool];

function check(paths, format) {
  console.log(`Checking ${format} clones introduced after ${baseRef}`);
  run(process.execPath, [
    ...launcher,
    ...paths,
    "--format",
    format,
    "--min-tokens",
    "100",
    "--min-lines",
    "10",
    "--skip-comments",
    "--ignore",
    ignore,
    "--baseline-from-ref",
    baseRef,
    "--fail-on-new-clones",
    "0",
    "--reporters",
    "console",
    "--no-colors",
    "--no-tips",
  ]);
}

check(["crates", "desktop/src-tauri", "hosted/server/src", "hosted/worker/src"], "rust");
const frontend = ["desktop/frontend/src", "hosted/web/src", "shared/frontend"];
check(frontend, "typescript");
check(frontend, "tsx");
