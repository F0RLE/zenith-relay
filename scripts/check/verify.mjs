import { spawn as spawnProcess } from "node:child_process";
import { join } from "node:path";
import { stripVTControlCharacters } from "node:util";
import { repoRoot } from "../lib/rust-env.mjs";
import { changedFiles, changesFor } from "./changed.mjs";
import { acquireActivity } from "../lib/activity.mjs";
import { cargo, companionTests, compiler, frontend, inventory, localAccountTests, manifests, preflight, rustFormat, rustLint, rustTests, step } from "./steps.mjs";

const STDERR_TAIL_BYTES = 4096;
const SYSTEM_ERROR = /\b(EACCES|EADDRINUSE|ECONNREFUSED|ENOENT|ENOSPC|ENOTDIR|EPERM|ETIMEDOUT)(?=:|$)/m;

function stderrHint(tail) {
  // Summarize known diagnostics without echoing arguments, paths, or values from stderr.
  const text = stripVTControlCharacters(tail.toString("utf8"));
  const compiler = /^\s*error\[(E\d{4})\]:/m.exec(text);
  if (compiler) return `rustc ${compiler[1]}`;
  const tests = /^\s*([1-9]\d{0,5}) fail[ \t]*\r?$/m.exec(text);
  if (tests) return `failed tests: ${tests[1]}`;
  return SYSTEM_ERROR.exec(text)?.[1];
}

function failureReason({ error, status, signal }) {
  if (error) {
    const code = SYSTEM_ERROR.exec(error.code ?? "")?.[1];
    return code ? `could not start: ${code}` : "could not start";
  }
  if (signal) return `terminated by ${signal}`;
  return Number.isInteger(status) ? `exit ${status}` : "no exit status";
}

export function parseVerifyArgs(args) {
  const options = { quick: false, help: false, base: undefined, jobs: 2 };
  for (let index = 0; index < args.length; index++) {
    const arg = args[index];
    if (arg === "--quick") options.quick = true;
    else if (arg === "--changed") options.changed = true;
    else if (arg === "--plan") options.plan = true;
    else if (arg === "--help" || arg === "-h") options.help = true;
    else if (arg === "--jobs") {
      const value = args[++index];
      if (value === "auto") options.jobs = Number.MAX_SAFE_INTEGER;
      else if (/^[1-9]\d*$/.test(value ?? "") && Number.isSafeInteger(Number(value))) options.jobs = Number(value);
      else throw new Error("--jobs requires auto or a positive integer.");
    }
    else if (arg === "--base") {
      const value = args[++index];
      if (!value || value.startsWith("-")) throw new Error("--base requires a Git reference.");
      options.base = value;
    } else throw new Error(`Unknown argument: ${arg}`);
  }
  if (options.changed && options.quick) throw new Error("Choose --changed or --quick; quick excludes Rust.");
  return options;
}

export function verificationSteps({ quick = false, base, files } = {}) {
  const areas = files ? changesFor(files) : new Set(["all"]);
  const selected = name => areas.has("all") || areas.has(name);
  if (!areas.size) return [];
  const packages = Object.keys(manifests).filter(selected);
  const desktop = selected("desktop"), web = selected("web");
  const guardrails = packages.length > 0 || selected("scripts");
  const steps = preflight(base, { guardrails, duplicates: guardrails || desktop || web });
  if (!quick && selected("all")) steps.push(compiler("rust"));
  else if (!quick) {
    for (const name of ["core", "desktop", "hosted", "hosted:local", "worker"]) {
      if (selected(name === "desktop" ? "native" : name.split(":")[0])) {
        steps.push(compiler(name));
      }
    }
    const documentationTests = [
      ...(areas.has("connectors") ? ["inventory_tests::", "documented_partner_policy_matches_both_audiences"] : []),
      ...(areas.has("help") ? ["definitions_are_unique_valid_and_documented"] : []),
    ];
    if (documentationTests.length && !selected("core")) steps.push(cargo("Documented Core contracts",
      "test", "--locked", "--manifest-path", manifests.core, "--lib", "--",
      ...documentationTests,
    ));
  }
  if (desktop) steps.push(...frontend("desktop"));
  if (web) steps.push(...frontend("web"));
  if (!quick) {
    for (const area of packages) steps.push(rustFormat(area), rustLint(area), rustTests(area));
    if (selected("native")) steps.push(companionTests("native"));
    if (selected("hosted")) steps.push(companionTests("hosted"), localAccountTests());
    if (areas.has("database")) {
      const target = ["--manifest-path", manifests.hosted, "--test", "schema_baseline", "--test", "bootstrap"];
      const label = "Disposable PostgreSQL: schema, upgrade and restart";
      steps.push(inventory(label, target, [
        "equivalence::clean_schema_and_incremental_upgrade_have_identical_definitions_and_grants",
        "claimed_installation_upgrades_to_persistent_workspace_without_reset",
        "empty_install_restart_and_fail_closed",
      ]));
      steps.push({ ...cargo(label, "test", "--locked", ...target, "--", "--ignored", "--test-threads=1"), postgres: true });
    }
    if (desktop) {
      steps.push({ ...step("Desktop browser tests", ["run", "test:e2e"], "desktop/frontend", "desktop"),
        env: { RELAY_VERIFY_BUILT_DESKTOP: "1" } });
    }
    if (web) {
      steps.push(step("Built Hosted web tests", ["run", "test:built"], "hosted/web", "web"));
      steps.push(step("Web browser tests", ["run", "test:e2e"], "hosted/web", "web"));
    }
    if (selected("all") || files?.some(file => /\/(bun\.lock|package\.json|Cargo\.(lock|toml))$/.test(file))) {
      if (desktop) steps.push(step("Desktop dependency audit", ["audit"], "desktop/frontend", "desktop"));
      if (web) steps.push(step("Web dependency audit", ["audit"], "hosted/web", "web"));
      for (const area of packages) {
        const lockfile = manifests[area].replace("Cargo.toml", "Cargo.lock");
        steps.push(cargo(`Rust dependency audit: ${lockfile}`, "audit", "--file", lockfile));
      }
    }
  }
  return steps;
}

export async function runVerification(steps, { root = repoRoot(), spawn = spawnProcess, log = console.log, stderr = process.stderr, jobs = 2 } = {}) {
  if (!Number.isSafeInteger(jobs) || jobs < 1) throw new Error("Check concurrency must be a positive integer.");
  const pg = steps.some(step => step.postgres) && (await import("../setup/environment.mjs")).localTools(process.env).pg;
  if (pg === null) throw Error("Database changes need RELAY_TEST_PG_BIN. Run bun run doctor --hosted.");
  const started = performance.now();
  const runStep = async (step, index) => {
    const stepStarted = performance.now();
    const cwd = join(root, step.directory);
    let tail = Buffer.alloc(0);
    let listing = "";
    log(`[verify ${index + 1}/${steps.length}] ${step.label}`);
    const result = await new Promise((resolve) => {
      try {
        const child = spawn(process.execPath, step.args, {
          cwd, env: { ...process.env, ...step.env, ...(step.postgres && { RELAY_TEST_PG_BIN: pg }) },
          stdio: ["inherit", step.requiredTests ? "pipe" : "inherit", "pipe"],
          shell: false, windowsHide: true,
        });
        child.once("error", (error) => resolve({ error }));
        child.once("close", (status, signal) => resolve({ status, signal }));
        if (step.requiredTests) child.stdout.setEncoding("utf8").on("data", chunk => { listing += chunk; });
        child.stderr?.on("data", (chunk) => {
          tail = chunk.length >= STDERR_TAIL_BYTES
            ? Buffer.from(chunk.subarray(-STDERR_TAIL_BYTES))
            : Buffer.concat([tail.subarray(Math.max(0, tail.length + chunk.length - STDERR_TAIL_BYTES)), chunk]);
        });
        child.stderr?.pipe(stderr, { end: false });
      } catch (error) {
        resolve({ error });
      }
    });
    const elapsed = ((performance.now() - stepStarted) / 1000).toFixed(1);
    if (result.error || result.signal || result.status !== 0) {
      const hint = stderrHint(tail);
      return {
        code: result.status > 0 ? result.status : 1,
        summary: `[verify] Failed: ${step.label} (${failureReason(result)}, ${elapsed}s)\n[verify] cwd: ${cwd}${hint ? `\n[verify] stderr: ${hint}` : ""}`,
      };
    }
    if (step.requiredTests) {
      const names = new Set(stripVTControlCharacters(listing).split(/\r?\n/));
      const missing = step.requiredTests.filter(name => !names.has(`${name}: test`));
      if (missing.length) return { code: 1, summary: `[verify] ${step.label}: missing required tests: ${missing.join(", ")}` };
    }
    log(`[verify] Passed: ${step.label} (${elapsed}s)`);
    return null;
  };
  const lanes = new Map();
  for (const [index, step] of steps.entries()) {
    if (!step.lane || step.lane === "preflight") {
      const failure = await runStep(step, index);
      if (failure) {
        log(failure.summary);
        return failure.code;
      }
    } else {
      if (!lanes.has(step.lane)) lanes.set(step.lane, []);
      lanes.get(step.lane).push({ step, index });
    }
  }
  const failures = [];
  const pending = [...lanes.values()];
  let next = 0;
  const worker = async () => {
    while (failures.length === 0 && next < pending.length) {
      const lane = pending[next++];
      for (const { step, index } of lane) {
        if (failures.length > 0) return;
        const failure = await runStep(step, index);
        if (failure) { failures.push(failure); return; }
      }
    }
  };
  // Let started checks finish before printing their failure summaries.
  await Promise.all(Array.from({ length: Math.min(jobs, pending.length) }, worker));
  if (failures.length > 0) {
    for (const { summary } of failures) log(summary);
    return failures[0].code;
  }
  log(`[verify] All selected checks passed (${((performance.now() - started) / 1000).toFixed(1)}s).`);
  return 0;
}

if (import.meta.main) {
  try {
    const options = parseVerifyArgs(process.argv.slice(2));
    if (options.help) {
      console.log("Usage: bun run verify [--quick | --changed] [--plan] [--base <git-ref>] [--jobs <N|auto>]");
      console.log("--changed: staged, unstaged and untracked paths, plus branch changes with --base.");
      console.log("--plan: show selected commands without executing them.");
      console.log("Default: scripts, docs, guardrails, UI/web builds, Rust, browsers and dependency audits.");
      console.log("--quick: scripts, docs, guardrails and UI/web checks only; skips Rust, browsers and audits.");
      console.log("--jobs: concurrent lanes (default 2; 1 sequential, auto runs all independent lanes).");
      console.log("Prepare locked dependencies, native tools, Chromium and cargo-audit first; audits need network access.");
    } else {
      if (options.changed) options.files = changedFiles(options.base);
      const steps = verificationSteps(options);
      if (!steps.length) console.log("[verify] No local changes. Use --base to include branch commits.");
      else {
        console.log(`[verify] ${options.changed ? "Changed files" : options.quick ? "Quick" : "Full"} local verification: ${steps.length} steps.`);
        if (options.plan) {
          for (const { lane, directory, label, args } of steps) console.log(`[${lane}] ${label} (${directory}): bun ${args.join(" ")}`);
        } else {
          const release = acquireActivity("verify");
          try { process.exitCode = await runVerification(steps, { jobs: options.jobs }); }
          finally { release(); }
        }
      }
    }
  } catch (error) {
    console.error(`[verify] ${error.message}`);
    process.exitCode = 2;
  }
}
