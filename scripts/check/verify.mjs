import { spawn as spawnProcess } from "node:child_process";
import { join } from "node:path";
import { stripVTControlCharacters } from "node:util";
import { repoRoot } from "../lib/rust-env.mjs";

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
    else if (arg === "--help" || arg === "-h") options.help = true;
    else if (arg === "--jobs") {
      const value = args[++index];
      if (!/^[1-3]$/.test(value ?? "")) throw new Error("--jobs requires 1, 2 or 3 independent check lanes.");
      options.jobs = Number(value);
    }
    else if (arg === "--base") {
      const value = args[++index];
      if (!value || value.startsWith("-")) throw new Error("--base requires a Git reference.");
      options.base = value;
    } else throw new Error(`Unknown argument: ${arg}`);
  }
  return options;
}

export function verificationSteps({ quick = false, base } = {}) {
  const steps = [];
  const add = (label, args, directory = ".", lane = "preflight") => steps.push({ label, args, directory, lane });
  const cargo = (label, args) => add(label, ["scripts/build/cargo.mjs", ...args], ".", "rust");
  add("Script tests", ["test", "./scripts/check", "./scripts/lib", "./scripts/maintenance", "./scripts/build"]);
  add("Documentation", ["scripts/check/check-docs.mjs"]);
  for (const name of ["agent-guardrails", "duplicate-code"]) {
    add(name, [`scripts/check/check-${name}.mjs`, ...(base ? [base] : [])]);
  }
  add("Desktop UI tests", ["run", "test:unit"], "desktop/frontend", "desktop");
  add("Desktop UI build and budgets", ["run", "build"], "desktop/frontend", "desktop");
  add("Web preview tests", ["run", "test"], "hosted/web", "web");
  add("Web preview build", ["run", "build"], "hosted/web", "web");
  if (!quick) {
    for (const manifest of ["crates/relay-core/Cargo.toml", "desktop/src-tauri/Cargo.toml", "hosted/server/Cargo.toml"]) {
      cargo(`Rust formatting: ${manifest}`, ["fmt", "--manifest-path", manifest, "--all", "--", "--check"]);
      cargo(`Rust lint: ${manifest}`, ["clippy", "--manifest-path", manifest, "--all-targets", "--locked", "--", "-D", "warnings"]);
      cargo(`Rust tests: ${manifest}`, ["test", "--manifest-path", manifest, "--locked", ...(manifest.startsWith("desktop/src-tauri/") ? ["--", "--test-threads=1"] : [])]);
    }
    add("Desktop browser tests", ["run", "test:e2e"], "desktop/frontend", "desktop");
    add("Web browser tests", ["run", "test:e2e"], "hosted/web", "web");
    add("Desktop dependency audit", ["audit"], "desktop/frontend", "desktop");
    add("Web dependency audit", ["audit"], "hosted/web", "web");
    for (const lockfile of ["crates/relay-core/Cargo.lock", "desktop/src-tauri/Cargo.lock", "hosted/server/Cargo.lock"]) {
      cargo(`Rust dependency audit: ${lockfile}`, ["audit", "--file", lockfile]);
    }
  }
  return steps;
}

export async function runVerification(steps, { root = repoRoot(), spawn = spawnProcess, log = console.log, stderr = process.stderr, jobs = 2 } = {}) {
  if (!Number.isInteger(jobs) || jobs < 1 || jobs > 3) throw new Error("Check concurrency must be between 1 and 3.");
  const started = performance.now();
  const runStep = async (step, index) => {
    const stepStarted = performance.now();
    const cwd = join(root, step.directory);
    let tail = Buffer.alloc(0);
    log(`[verify ${index + 1}/${steps.length}] ${step.label}`);
    const result = await new Promise((resolve) => {
      try {
        const child = spawn(process.execPath, step.args, {
          cwd, env: process.env, stdio: ["inherit", "inherit", "pipe"],
          shell: false, windowsHide: true,
        });
        child.once("error", (error) => resolve({ error }));
        child.once("close", (status, signal) => resolve({ status, signal }));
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
      console.log("Usage: bun run verify [--quick] [--base <git-ref>] [--jobs <1-3>]");
      console.log("Default: scripts, docs, guardrails, UI/web builds, Rust, browsers and dependency audits.");
      console.log("--quick: scripts, docs, guardrails and UI/web checks only; skips Rust, browsers and audits.");
      console.log("--jobs: independent Desktop, web and Rust lanes (default 2; 1 runs sequentially).");
      console.log("Prepare locked dependencies, native tools, Chromium and cargo-audit first; audits need network access.");
    } else {
      console.log(options.quick ? "[verify] Quick local checks; not the full release gate." : "[verify] Full local verification.");
      process.exitCode = await runVerification(verificationSteps(options), { jobs: options.jobs });
    }
  } catch (error) {
    console.error(`[verify] ${error.message}`);
    process.exitCode = 2;
  }
}
