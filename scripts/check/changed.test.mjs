import { expect, test } from "bun:test";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, renameSync, rmSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { changedFiles } from "./changed.mjs";
import { parseVerifyArgs, verificationSteps } from "./verify.mjs";

const plan = (...files) => verificationSteps({ files });
const labels = (...files) => plan(...files).map(step => step.label);
const lanes = (...files) => [...new Set(plan(...files).map(step => step.lane))].sort();

test("changed mode includes staged, dirty and new paths and rejects an unknown base", () => {
  const cwd = mkdtempSync(join(tmpdir(), "relay changed "));
  const git = (...args) => execFileSync("git", args, { cwd, windowsHide: true, stdio: "pipe" });
  try {
    git("init", "-q");
    writeFileSync(join(cwd, "index.md"), "staged");
    writeFileSync(join(cwd, "changed file.ts"), "staged");
    git("add", "--", "index.md", "changed file.ts");
    writeFileSync(join(cwd, "changed file.ts"), "worktree");
    writeFileSync(join(cwd, "новый файл.rs"), "");
    expect(changedFiles(undefined, cwd).sort()).toEqual(["changed file.ts", "index.md", "новый файл.rs"]);
    expect(() => changedFiles("missing-ref", cwd)).toThrow();
  } finally { rmSync(cwd, { recursive: true }); }
});

test("a committed cross-app move plus an unstaged deletion selects both apps and the deleted input", () => {
  const cwd = mkdtempSync(join(tmpdir(), "relay-move-"));
  const git = (...args) => execFileSync("git", [
    "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
    "-c", "commit.gpgsign=false", "-c", "core.hooksPath=.git/no-hooks", ...args,
  ], { cwd, windowsHide: true, stdio: "pipe" });
  try {
    git("init", "-q");
    for (const dir of ["desktop/frontend", "hosted/web", "hosted/worker"]) mkdirSync(join(cwd, dir), { recursive: true });
    const before = "desktop/frontend/view.ts", after = "hosted/web/view.ts", deleted = "hosted/worker/lib.rs";
    writeFileSync(join(cwd, before), "export default 1;");
    writeFileSync(join(cwd, deleted), "fn sample() {}");
    git("add", ".");
    git("commit", "-qm", "fixture");
    renameSync(join(cwd, before), join(cwd, after));
    git("add", "-A");
    git("commit", "-qm", "move fixture");
    unlinkSync(join(cwd, deleted));
    expect(changedFiles(undefined, cwd)).toEqual([deleted]);
    const paths = changedFiles("HEAD^", cwd);
    expect(paths.sort()).toEqual([before, after, deleted]);
    expect(lanes(...paths)).toEqual(["desktop", "preflight", "rust", "web"]);
  } finally { rmSync(cwd, { recursive: true, force: true }); }
});

test("an empty checkout runs nothing, ordinary docs do not start compilers, and unknown paths get full checks", () => {
  expect(plan()).toEqual([]);
  expect(labels("docs/roadmaps/DESKTOP.md")).toEqual(["Script tests", "Documentation"]);
  expect(plan("new-build-system/file")).toEqual(verificationSteps());
  expect(plan(".github/workflows/build.yml")).toEqual(verificationSteps());
  expect(parseVerifyArgs(["--changed", "--plan", "--base", "HEAD"])).toMatchObject({ changed: true, plan: true, base: "HEAD" });
  expect(() => parseVerifyArgs(["--changed", "--quick"])).toThrow();
});

test("cross-product inputs include their consuming tests without pulling in unrelated builds", () => {
  expect(lanes("shared/frontend/src/pool.ts")).toEqual(["desktop", "preflight", "web"]);
  expect(lanes("hosted/web/src/Button.tsx")).toEqual(["preflight", "web"]);
  expect(lanes("desktop/frontend/src/i18n/registry.json")).toEqual(["desktop", "preflight", "rust"]);
  expect(lanes("hosted/server/inference.openapi.yaml")).toEqual(["preflight", "rust", "web"]);
  expect(labels("docs/architecture/CONNECTION_METHODS.md")).toContain("Documented Core contracts");
  expect(labels("docs/help/ru/README.md")).toContain("Documented Core contracts");
  for (const folder of ["relay-vault-envelope", "relay-hosted-device", "relay-core"]) {
    const steps = labels(`crates/${folder}/src/lib.rs`);
    for (const target of ["desktop", "hosted", "hosted:local"]) expect(steps).toContain(`Rust compiler: ${target}`);
    expect(steps).not.toContain("Rust compiler: worker");
  }
  const worker = labels("hosted/worker/Cargo.lock");
  expect(worker).toContain("Rust compiler: worker");
  expect(worker).toContain("Rust compiler: hosted");
  expect(worker).toContain("Rust dependency audit: hosted/worker/Cargo.lock");
  expect(worker).not.toContain("Rust compiler: desktop");
  expect(plan("hosted/server/src/main.rs").some(step => step.postgres)).toBe(false);
  const db = plan("hosted/server/migrations/0123.sql");
  const migrations = db.filter(step => step.postgres);
  expect(migrations).toHaveLength(1);
  const run = migrations[0];
  expect(run.args).toEqual(expect.arrayContaining(["--ignored", "schema_baseline", "bootstrap"]));
  const discover = db[db.indexOf(run) - 1];
  expect(discover.args).toEqual([...run.args.slice(0, -1), "--list"]);
  expect(discover.requiredTests).toEqual(expect.arrayContaining([
    "equivalence::clean_schema_and_incremental_upgrade_have_identical_definitions_and_grants",
    "claimed_installation_upgrades_to_persistent_workspace_without_reset",
    "empty_install_restart_and_fail_closed",
  ]));
});

test("only a Desktop browser step following its own build may reuse the build", () => {
  const steps = plan("desktop/frontend/src/view.tsx");
  const flagged = steps.filter(step => step.env?.RELAY_VERIFY_BUILT_DESKTOP === "1");
  expect(flagged.map(step => step.label)).toEqual(["Desktop browser tests"]);
  expect(steps.findIndex(step => step.args.includes("build"))).toBeLessThan(steps.indexOf(flagged[0]));
  expect(steps.some(step => step.args.includes("audit"))).toBe(false);
});
