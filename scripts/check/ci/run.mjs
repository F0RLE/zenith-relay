import { parseArgs } from "node:util";
import { acquireActivity } from "../../lib/activity.mjs";
import { cargo, companionTests, compiler, frontend, isolated, localAccountTests, manifests, preflight, rustFormatSteps, rustLint, rustTests } from "../steps.mjs";
import { runVerification } from "../verify.mjs";
import { dispatchChecks, integrationChecks } from "./hosted.mjs";

const native = ["--manifest-path", manifests.native];
const suites = {
  dev: base => preflight(base),
  format: () => rustFormatSteps(),
  "desktop-ui": () => frontend("desktop"),
  "hosted-ui": () => frontend("web"),
  core: () => [
    compiler("core"), rustLint("core"), rustTests("core"),
    ...isolated("Bounded pool admission", ["--manifest-path", manifests.core, "--lib"],
      ["runtime::admission::tests::load::large_mixed_queue_reaches_per_principal_limit_without_starvation"]),
  ],
  desktop: () => [compiler("desktop"), rustLint("native"), ...desktopTests(false)],
  "desktop-keyring": keyringTests,
  windows: () => [
    compiler("desktop"),
    cargo("Compile Windows Rust tests", "test", ...native, "--locked", "--no-run", "--timings"),
    ...desktopTests(true),
  ],
  worker: () => [compiler("worker"), rustLint("worker"), rustTests("worker")],
  hosted: () => [
    compiler("hosted"), compiler("hosted:caddy"), compiler("hosted:local"), localAccountTests(),
    rustLint("hosted", ["--features", "caddy-tests"]), companionTests("hosted"),
  ],
  "hosted-integration": () => integrationChecks(),
  "hosted-package": () => dispatchChecks(true),
};

function keyringTests() {
  return isolated("Native credential store", native, ["key_storage::native::tests::synthetic_secret_survives_entry_recreation"]);
}

function desktopTests(windows) {
  return [rustTests("native"), ...keyringTests(), companionTests("native", windows)];
}

export function ciSteps(name, base) {
  if (!Object.hasOwn(suites, name)) throw Error(`Unknown CI group: ${name}. Use bun run ci --help.`);
  if (base && (name !== "dev" || base.startsWith("-"))) throw Error("--base <git-ref> is for the dev group only.");
  return suites[name](base);
}

function prerequisites(name, env) {
  const common = ["RELAY_TEST_PG_BIN", "RELAY_TEST_CADDY"];
  const required = name === "hosted-package" ? [...common, "RELAY_HOSTED_TEST_BUNDLE"]
    : name === "hosted-integration" ? [...common, "RELAY_TEST_PGBACKREST", "RELAY_TEST_MINIO", "RELAY_TEST_MINIO_CLIENT"] : [];
  const missing = required.filter(key => !env[key]);
  if (name === "hosted-integration" && env.RELAY_HOSTED_TEST_WEB !== "1") missing.push("RELAY_HOSTED_TEST_WEB=1");
  if (missing.length) throw Error(`Missing CI fixtures: ${missing.join(", ")}. See hosted/server/VERIFICATION.md.`);
}

export function developmentBase(base, env) {
  if (env.GITHUB_EVENT_NAME !== "pull_request") return base;
  if (!/^[a-f0-9]{40}$/.test(env.BASE_SHA ?? "") || (base && base !== env.BASE_SHA)) {
    throw Error("Development checks require the pull request base SHA.");
  }
  return env.BASE_SHA;
}

async function main(args) {
  const { values, positionals } = parseArgs({ args, allowPositionals: true, options: {
    plan: { type: "boolean" }, base: { type: "string" }, help: { type: "boolean", short: "h" },
  } });
  if (values.help || !args.length) {
    console.log("Usage: bun run ci <group> [--plan] [--base <git-ref>]\nGroups: " + Object.keys(suites).join(", "));
    console.log("--plan alone lists every group. This runs checks, not runner provisioning or publication.");
    console.log("desktop, windows and desktop-keyring write and remove one synthetic native credential.");
    return;
  }
  if (positionals.length > 1 || (!positionals.length && !values.plan) || values.base === "") throw Error("Expected one CI group. See --help.");
  if (values.base && positionals[0] !== "dev") throw Error("--base <git-ref> is for the dev group only.");
  for (const group of positionals.length ? positionals : Object.keys(suites)) {
    const base = group === "dev" && !values.plan ? developmentBase(values.base, process.env) : values.base;
    const steps = ciSteps(group, base);
    if (values.plan) {
      for (const { label, directory, args } of steps) console.log(`[${group}] ${label} (${directory}): bun ${args.join(" ")}`);
      continue;
    }
    prerequisites(group, process.env);
    const release = acquireActivity("verify");
    try { process.exitCode = await runVerification(steps, { jobs: 1 }); }
    finally { release(); }
  }
}

if (import.meta.main) {
  try { await main(process.argv.slice(2)); }
  catch (error) { console.error(`[ci] ${error.message}`); process.exitCode = 2; }
}
