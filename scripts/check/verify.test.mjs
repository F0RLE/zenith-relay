import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { EventEmitter } from "node:events";
import { join } from "node:path";
import { Writable } from "node:stream";
import { fileURLToPath } from "node:url";
import { parseVerifyArgs, runVerification, verificationSteps } from "./verify.mjs";
import { ciSteps } from "./ci/run.mjs";
import { formatSteps } from "../maintenance/format.mjs";

function completedChild(result = { status: 0 }) {
  const child = new EventEmitter();
  queueMicrotask(() => result.error ? child.emit("error", result.error) : child.emit("close", result.status, result.signal));
  return child;
}

describe("repository verification command", () => {
  test("local formatting uses the CI manifests and writes only on explicit request", () => {
    const checks = ciSteps("format");
    expect(formatSteps([])).toEqual(checks);
    expect(checks).toHaveLength(4);
    const writes = formatSteps(["--write"]);
    expect(writes.map(step => [...step.args, "--", "--check"])).toEqual(checks.map(step => step.args));
    for (const args of [["--write", "--quick"], ["--writ"], ["core"]]) expect(() => formatSteps(args)).toThrow();
  });

  test("root and frontend commands use the same repository runner", () => {
    const root = JSON.parse(readFileSync(new URL("../../package.json", import.meta.url), "utf8"));
    const frontend = JSON.parse(readFileSync(new URL("../../desktop/frontend/package.json", import.meta.url), "utf8"));
    expect(root.scripts.verify).toBe("bun scripts/check/verify.mjs");
    expect(frontend.scripts.verify).toBe("bun ../../scripts/check/verify.mjs");
    const workflow = readFileSync(new URL("../../.github/workflows/build.yml", import.meta.url), "utf8");
    // CI owns separate browser/native/audit jobs; it must not recurse into all of them.
    expect(workflow).not.toMatch(/bun run verify/);
    expect(workflow).toContain("bun run ci desktop-ui");
    expect(workflow).toContain("bun run ci desktop\n");
    expect(verificationSteps()).toEqual(expect.arrayContaining([
      ...ciSteps("dev"), ...ciSteps("desktop-ui"), ...ciSteps("hosted-ui"),
      ...ciSteps("format"), ...ciSteps("worker").slice(1), ciSteps("desktop").find(s => s.args[1] === "test"),
    ]));
    expect(() => ciSteps("constructor")).toThrow("Unknown CI group");
    expect(() => ciSteps("hosted", "HEAD")).toThrow("dev group only");
  });

  test("full checks include Core, Desktop, Hosted server and worker, browsers and all dependency audits", () => {
    const steps = verificationSteps();
    expect(steps.find(step => step.lane === "rust").args).toEqual(["run", "check:rust"]);
    for (const manifest of ["crates/relay-core/Cargo.toml", "desktop/src-tauri/Cargo.toml", "hosted/server/Cargo.toml", "hosted/worker/Cargo.toml"]) {
      for (const command of ["fmt", "clippy", "test"]) {
        expect(steps.some(({ args }) => args[1] === command && args.includes(manifest))).toBe(true);
      }
      expect(steps.some(({ args }) => args[1] === "audit" && args.includes(manifest.replace("Cargo.toml", "Cargo.lock")))).toBe(true);
    }
    for (const directory of ["desktop/frontend", "hosted/web"]) {
      expect(steps.some((step) => step.directory === directory && step.args.includes("test:e2e"))).toBe(true);
      expect(steps.some((step) => step.directory === directory && step.args[0] === "audit")).toBe(true);
    }
    const desktop = steps.find(({ args }) => args[1] === "test" && args.includes("desktop/src-tauri/Cargo.toml"));
    expect(desktop.args).toContain("--test-threads=1");
    for (const target of ["zenith-relay-hosted-device", "zenith-relay-vault-envelope", "local-account-workspace",
      ...(process.platform === "win32" ? ["zenith-relay-windows-power", "zenith-relay-windows-launch"] : [])]) {
      expect(steps.some(({ args }) => args[1] === "test" && args.includes("--lib") && args.includes(target))).toBe(true);
    }
  });

  test("quick mode retains local checks and makes its narrower scope explicit", () => {
    const quick = verificationSteps({ quick: true, base: "origin/release/1.1.5" });
    expect(quick).toHaveLength(8);
    expect(quick.filter(({ args }) => args.includes("origin/release/1.1.5"))).toHaveLength(2);
    expect(quick.some(({ args }) => args.some(arg => ["scripts/build/cargo.mjs", "audit", "test:e2e", "test:built"].includes(arg)))).toBe(false);
    expect(quick.filter(({ args }) => args.includes("build"))).toHaveLength(2);
  });

  test("rejects unknown flags and missing base references", () => {
    expect(parseVerifyArgs(["--quick", "--base", "HEAD"])).toEqual({ quick: true, help: false, base: "HEAD", jobs: 2 });
    expect(parseVerifyArgs(["--jobs", "1"]).jobs).toBe(1);
    expect(parseVerifyArgs(["--jobs", "3"]).jobs).toBe(3);
    expect(parseVerifyArgs(["--jobs", "12"]).jobs).toBe(12);
    expect(parseVerifyArgs(["--jobs", "auto"]).jobs).toBeGreaterThan(3);
    expect(parseVerifyArgs(["-h"]).help).toBe(true);
    for (const args of [["--skip-tests"], ["--base"], ["--base", "--quick"], ["--jobs"], ["--jobs", "0"], ["--jobs", "-1"], ["--jobs", "2junk"]]) {
      expect(() => parseVerifyArgs(args)).toThrow();
    }
  });

  test("anchors working directories and preserves arguments without a shell", async () => {
    const root = join(process.cwd(), "synthetic checkout with spaces");
    const calls = [];
    const code = await runVerification(verificationSteps({ quick: true }), {
      root, log() {}, spawn(command, args, options) { calls.push({ command, args, options }); return completedChild(); },
    });
    expect(code).toBe(0);
    expect(calls).toHaveLength(8);
    expect(calls[0].options.cwd).toBe(root);
    expect(calls.at(-1).options.cwd).toBe(join(root, "hosted/web"));
    expect(calls.every(({ command, options }) => command === process.execPath && options.shell === false && options.windowsHide)).toBe(true);
  });

  test("stops at the first preflight failure, interruption or spawn error", async () => {
    const startup = Object.assign(new Error("synthetic private detail"), { code: "ENOENT" });
    for (const [result, status, reason] of [
      [{ status: 1 }, 1, "exit 1"],
      [{ status: 7 }, 7, "exit 7"],
      [{ status: null, signal: "SIGTERM" }, 1, "terminated by SIGTERM"],
      [{ error: startup }, 1, "could not start: ENOENT"],
    ]) {
      let calls = 0;
      const messages = [];
      const root = join(process.cwd(), "synthetic checkout with spaces");
      const code = await runVerification(verificationSteps({ quick: true }), {
        root, log: message => messages.push(message),
        spawn() { calls++; return completedChild(calls === 2 ? result : { status: 0 }); },
      });
      expect(calls).toBe(2);
      expect(code).toBe(status);
      expect(messages.at(-1)).toContain(`Failed: Documentation (${reason}, `);
      expect(messages.at(-1)).toContain(`\n[verify] cwd: ${root}`);
      expect(messages.at(-1)).not.toContain("synthetic private detail");
    }
  });

  test.each([
    ["last diagnostic", "\n\x1b[31merror[E0425]: synthetic private detail\x1b[0m\n", "rustc E0425"],
    ["test result", "\n 2 fail\n", "failed tests: 2"],
    ["system error", "\nerror: ENOENT: synthetic private detail\n", "ENOENT"],
    ["unrecognized tail", "\nsynthetic private detail\n", null],
  ])("reports safe stderr metadata for %s without withholding live output", async (_label, ending, hint) => {
    const source = `error[E0321]: outside capture limit\n${"x".repeat(32_768)}${ending}`;
    const root = fileURLToPath(new URL("../../", import.meta.url));
    const messages = [];
    const chunks = [];
    const stderr = new Writable({ write(chunk, _encoding, done) { chunks.push(chunk); done(); } });
    const code = await runVerification([{
      label: "Synthetic check",
      args: ["-e", `process.stderr.write("error[E0321]: outside capture limit\\n" + "x".repeat(32768) + ${JSON.stringify(ending)}); process.exitCode = 7;`],
      directory: "scripts",
    }], { root, stderr, log: message => messages.push(message) });
    expect(code).toBe(7);
    expect(Buffer.concat(chunks).toString("utf8")).toBe(source);
    expect(messages.at(-1)).toContain(`\n[verify] cwd: ${join(root, "scripts")}`);
    if (hint) expect(messages.at(-1)).toContain(`\n[verify] stderr: ${hint}`);
    else expect(messages.at(-1)).not.toContain("[verify] stderr:");
    expect(messages.at(-1)).not.toContain("synthetic private detail");
    expect(messages.at(-1)).not.toContain("E0321");
  });

  test("preflight finishes before bounded parallel lanes, with no same-lane overlap", async () => {
    const calls = [];
    const active = new Set();
    let maximum = 0;
    const steps = [
      { label: "preflight", args: ["preflight"], directory: ".", lane: "preflight" },
      ...["desktop", "web", "rust"].flatMap((lane) => [1, 2].map((number) => ({ label: `${lane}${number}`, args: [lane], directory: ".", lane }))),
    ];
    const result = await runVerification(steps, { jobs: 2, log() {}, spawn(_command, args) {
      const lane = args[0];
      expect(active.has(lane)).toBe(false);
      if (lane !== "preflight") expect(calls[0]).toBe("preflight");
      expect(active.has("preflight")).toBe(false);
      calls.push(lane);
      active.add(lane);
      maximum = Math.max(maximum, active.size);
      const child = new EventEmitter();
      queueMicrotask(() => { active.delete(lane); child.emit("close", 0, null); });
      return child;
    } });
    expect(result).toBe(0);
    expect(maximum).toBe(2);
    expect(calls).toHaveLength(7);
    expect(active.size).toBe(0);
  });

  test("parallel failure waits for started work and schedules no remaining steps", async () => {
    const calls = [];
    const messages = [];
    const steps = ["desktop", "web", "rust"].flatMap((lane) => [1, 2].map((number) => ({ label: `${lane}${number}`, args: [lane], directory: ".", lane })));
    let finished = 0;
    const result = await runVerification(steps, { log: message => messages.push(message), spawn(_command, args) {
      calls.push(args[0]);
      const child = new EventEmitter();
      setTimeout(() => { finished++; child.emit("close", args[0] === "desktop" ? 7 : 0, null); }, args[0] === "desktop" ? 0 : 10);
      return child;
    } });
    expect(result).toBe(7);
    expect(calls).toEqual(["desktop", "web"]);
    expect(finished).toBe(2);
    expect(messages.at(-2)).toContain("Passed: web1");
    expect(messages.at(-1)).toContain("Failed: desktop1 (exit 7,");
  });

  test("single-job mode preserves lane ordering and synchronous spawn exceptions fail closed", async () => {
    const calls = [];
    const steps = ["desktop", "web", "rust"].flatMap((lane) => [1, 2].map((number) => ({ label: `${lane}${number}`, args: [lane], directory: ".", lane })));
    expect(await runVerification(steps, { jobs: 1, log() {}, spawn(_command, args) { calls.push(args[0]); return completedChild(); } })).toBe(0);
    expect(calls).toEqual(["desktop", "desktop", "web", "web", "rust", "rust"]);
    expect(await runVerification(steps, { log() {}, spawn() { throw new Error("synthetic spawn failure"); } })).toBe(1);
    for (const jobs of [0, -1, 1.5]) await expect(runVerification([], { jobs, log() {} })).rejects.toThrow();
  });

  test("a zero exit with no exact test is a CI failure and stops subsequent commands", async () => {
    const discover = { label: "Inventory", directory: ".", requiredTests: ["expected"],
      args: ["-e", 'console.log("not_expected: test\\nexpected: benchmark")'] };
    const messages = [];
    const result = await runVerification([discover, { ...discover, label: "Must not start" }],
      { log: message => messages.push(message) });
    expect(result).toBe(1);
    expect(messages.at(-1)).toContain("missing required tests: expected");
    expect(messages.join("")).not.toContain("Must not start");
    expect(await runVerification([{ ...discover, args: ["-e", 'console.log("\\x1b[32mexpected\\x1b[0m: test\\r\\n")'] }],
      { log() {} })).toBe(0);
  });

  test("native commands stay in one lane and each frontend builds before its browser suite", () => {
    const steps = verificationSteps();
    expect(steps.filter(({ args }) => args.includes("scripts/build/cargo.mjs")).every(({ lane }) => lane === "rust")).toBe(true);
    for (const [directory, lane] of [["desktop/frontend", "desktop"], ["hosted/web", "web"]]) {
      const frontend = steps.filter((step) => step.directory === directory);
      expect(frontend.every((step) => step.lane === lane)).toBe(true);
      const build = frontend.findIndex(({ args }) => args.includes("build"));
      expect(build).toBeGreaterThanOrEqual(0);
      expect(frontend.findIndex(({ args }) => args.includes("test:e2e"))).toBeGreaterThan(build);
      if (lane === "web") expect(frontend.findIndex(({ args }) => args.includes("test:built"))).toBeGreaterThan(build);
    }
  });
});
