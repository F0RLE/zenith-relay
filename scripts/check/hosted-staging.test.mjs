import { expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { repositorySlug, selectArchive, selectInstaller, verifyArchive } from "../../hosted/deploy/staging.mjs";

const repo = "example/relay";
const head = "a".repeat(40);
const base = "b".repeat(40);
const target = { repo, head, base, number: 8, branch: "work/hosted" };
const run = (file, id) => ({
  id, run_number: id, check_suite_id: id + 10, path: `.github/workflows/${file}`,
  event: "pull_request", head_sha: head, head_branch: target.branch,
  status: "completed", conclusion: "success", repository: { full_name: repo },
  head_repository: { full_name: repo },
  pull_requests: [{ number: target.number, head: { sha: head }, base: { sha: base } }],
});
const check = (name, suite, app = "github-actions") => ({
  name, head_sha: head, status: "completed", conclusion: "success",
  app: { slug: app }, check_suite: { id: suite },
});
const runs = [run("build.yml", 1), run("hosted-installer.yml", 2)];
const checks = [
  check("Check", 11), check("Release context", 13), check("CodeQL", 14, "github-advanced-security"),
  ...["actions", "javascript-typescript", "python", "rust"].map((name) => check(`Analyze (${name})`, 15)),
  check("Hosted packages (amd64)", 12),
];

test("selects the Ubuntu installer run for the current PR candidate", () => {
  expect(repositorySlug("https://github.com/example/relay.git")).toBe(repo);
  expect(repositorySlug("git@github.com:example/relay.git")).toBe(repo);
  expect(() => repositorySlug("https://example.com/example/relay.git")).toThrow("github.com");
  expect(selectInstaller(target, runs, checks)).toBe(2);
});

test("rejects foreign, stale, manually built and superseded packages", () => {
  for (const changed of [
    { head_repository: { full_name: "other/relay" } },
    { head_sha: "c".repeat(40) },
    { pull_requests: [{ number: target.number, head: { sha: head }, base: { sha: head } }] },
    { event: "workflow_dispatch" },
  ]) {
    expect(() => selectInstaller(target, [runs[0], { ...runs[1], ...changed }], checks))
      .toThrow("Build Hosted installers");
  }
  const newer = { ...runs[1], id: 3, run_number: 3, status: "in_progress", conclusion: null };
  expect(() => selectInstaller(target, [...runs, newer], checks)).toThrow("Build Hosted installers");
});

test("requires current green CI, metadata and security checks", () => {
  for (const name of ["Check", "Release context", "Analyze (rust)", "CodeQL", "Hosted packages (amd64)"]) {
    expect(() => selectInstaller(target, runs, checks.filter((check) => check.name !== name))).toThrow(name);
    expect(() => selectInstaller(target, runs, checks.map((check) =>
      check.name === name ? { ...check, conclusion: "failure" } : check))).toThrow(name);
  }
  const unrelated = checks.map((check) => check.name === "Check" ? { ...check, check_suite: { id: 77 } } : check);
  expect(() => selectInstaller(target, runs, unrelated)).toThrow("Check");
});

test("requires a unique, unexpired, checksummed artifact and verifies the exact bytes", () => {
  const bytes = Buffer.from("fixture");
  const digest = `sha256:${createHash("sha256").update(bytes).digest("hex")}`;
  const item = {
    id: 4, name: "relay-hosted-ubuntu-24.04-amd64", expired: false, digest,
    size_in_bytes: bytes.length, workflow_run: { id: 2, head_sha: head },
  };
  const archive = selectArchive([item], target, 2);
  expect(() => verifyArchive(bytes, archive)).not.toThrow();
  expect(() => verifyArchive(Buffer.from("fixture!"), archive)).toThrow("does not match");
  expect(() => verifyArchive(Buffer.from("FIXTURE"), archive)).toThrow("does not match");
  for (const artifacts of [[item, item], [{ ...item, expired: true }], [{ ...item, digest: null }]]) {
    expect(() => selectArchive(artifacts, target, 2)).toThrow("Ubuntu amd64 installer");
  }
  expect(() => selectArchive([item], target, 3)).toThrow("Ubuntu amd64 installer");
});
