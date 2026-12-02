import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const cwd = fileURLToPath(new URL("../../", import.meta.url));
const maxArchive = 128 * 1024 * 1024;
const artifactName = "relay-hosted-ubuntu-24.04-amd64";
const sha = /^[a-f0-9]{40}$/;
const digest = /^sha256:[a-f0-9]{64}$/;

function command(program, args, options = {}) {
  const result = spawnSync(program, args, {
    cwd, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"], timeout: 30_000, ...options,
  });
  if (result.error || result.status !== 0) {
    throw new Error(`${program} failed${result.error?.code ? ` (${result.error.code})` : ""}.`);
  }
  return result.stdout;
}

function api(path, binary = false) {
  return command("gh", ["api", "--hostname", "github.com", path], binary
    ? { encoding: "buffer", timeout: 180_000, maxBuffer: maxArchive }
    : {});
}

export function repositorySlug(remote) {
  const name = /^(?:https:\/\/github\.com\/|git@github\.com:|ssh:\/\/git@github\.com\/)([\w.-]+\/[\w.-]+)$/
    .exec(remote.replace(/\.git$/, ""))?.[1];
  if (!name) throw new Error("Expected a github.com origin.");
  return name;
}

function sameRepo(value, repo) {
  return value?.toLowerCase() === repo.toLowerCase();
}

function requireCheck(checks, name, app, head, suite) {
  const matches = checks.filter((check) => check.name === name && check.app?.slug === app
    && check.head_sha === head && (suite === undefined || check.check_suite?.id === suite));
  if (matches.length !== 1 || matches[0].status !== "completed" || matches[0].conclusion !== "success") {
    throw new Error(`${name} is not green for ${head.slice(0, 12)}.`);
  }
}

export function selectInstaller(target, runs, checks) {
  const { repo, number, branch, head, base } = target;
  const requiredRun = (path, label) => {
    const run = runs.filter((entry) => entry.path === `.github/workflows/${path}`
      && entry.event === "pull_request" && entry.head_sha === head && entry.head_branch === branch
      && sameRepo(entry.repository?.full_name, repo) && sameRepo(entry.head_repository?.full_name, repo)
      && entry.pull_requests?.some((pr) => pr.number === number && pr.head?.sha === head && pr.base?.sha === base))
      .sort((a, b) => b.run_number - a.run_number)[0];
    if (!Number.isSafeInteger(run?.id) || !Number.isSafeInteger(run.check_suite_id)
      || run.status !== "completed" || run.conclusion !== "success") {
      throw new Error(`${label} is not green for the current pull request.`);
    }
    return run;
  };

  const build = requiredRun("build.yml", "Build");
  requireCheck(checks, "Check", "github-actions", head, build.check_suite_id);
  requireCheck(checks, "Release context", "github-actions", head);
  requireCheck(checks, "CodeQL", "github-advanced-security", head);
  for (const language of ["actions", "javascript-typescript", "python", "rust"]) {
    requireCheck(checks, `Analyze (${language})`, "github-actions", head);
  }
  const installer = requiredRun("hosted-installer.yml", "Build Hosted installers");
  requireCheck(checks, "Hosted packages (amd64)", "github-actions", head, installer.check_suite_id);
  return installer.id;
}

export function selectArchive(artifacts, target, run) {
  const matches = artifacts.filter(({ name }) => name === artifactName);
  const item = matches[0];
  if (matches.length !== 1 || item.expired !== false || !Number.isSafeInteger(item.id) || item.id < 1
    || !Number.isSafeInteger(item.size_in_bytes) || item.size_in_bytes < 1 || item.size_in_bytes > maxArchive
    || !digest.test(item.digest)
    || (item.workflow_run && (item.workflow_run.id !== run || item.workflow_run.head_sha !== target.head))) {
    throw new Error("Expected one current Ubuntu amd64 installer with a GitHub SHA-256 digest.");
  }
  return { id: item.id, size: item.size_in_bytes, digest: item.digest };
}

export function verifyArchive(bytes, archive) {
  const actual = `sha256:${createHash("sha256").update(bytes).digest("hex")}`;
  if (bytes.length !== archive.size || actual !== archive.digest) {
    throw new Error("Downloaded installer archive does not match the GitHub artifact.");
  }
}

function promotion(repo, number, branch, head) {
  const endpoint = `repos/${repo}`;
  const get = (path) => JSON.parse(api(`${endpoint}/${path}`));
  const pr = get(`pulls/${number}`);
  if (pr.state !== "open" || pr.base?.ref !== "main" || !sameRepo(pr.base?.repo?.full_name, repo)
    || !sameRepo(pr.head?.repo?.full_name, repo) || pr.head.ref !== branch || pr.head.sha !== head) {
    throw new Error("Push this branch to its open, same-repository PR targeting main first.");
  }
  if (pr.mergeable !== true || !sha.test(pr.merge_commit_sha) || !sha.test(pr.base.sha)) {
    throw new Error("GitHub has no mergeable candidate for this pull request yet.");
  }
  const target = { repo, number, branch, head, base: pr.base.sha };
  const runs = get(`actions/runs?event=pull_request&head_sha=${head}&per_page=100`).workflow_runs;
  const checks = get(`commits/${head}/check-runs?filter=latest&per_page=100`).check_runs;
  const run = selectInstaller(target, runs, checks);
  const archive = selectArchive(get(`actions/runs/${run}/artifacts?per_page=100`).artifacts, target, run);
  return { run, revision: pr.merge_commit_sha, archive };
}

const shellQuote = (text) => `'${text.replaceAll("'", "'\\''")}'`;

function main(args) {
  if (args.includes("--help")) {
    console.log("Usage: bun run hosted:staging [--apply]\n"
      + "Preview the checked installer for this branch's PR; --apply updates the configured staging host.");
    return;
  }
  if (args.length > 1 || (args.length && args[0] !== "--apply")) throw new Error("Use --help for options.");
  const git = (...args) => command("git", args).trim();
  const branch = git("symbolic-ref", "--short", "HEAD");
  const head = git("rev-parse", "HEAD");
  const repo = repositorySlug(git("remote", "get-url", "origin"));
  const { number } = JSON.parse(command("gh", ["pr", "view", "--repo", `github.com/${repo}`, "--json", "number", "--", branch]));
  if (!sha.test(head) || !Number.isSafeInteger(number) || number < 1) throw new Error("Missing branch or PR revision.");
  const candidate = promotion(repo, number, branch, head);
  console.log(`PR #${number} · ${head.slice(0, 12)} · CI run ${candidate.run}\n`
    + `Installer revision: ${candidate.revision}\nArtifact: ${candidate.archive.digest}`);
  if (!args.length) return;

  const setting = (key) => {
    try {
      return git("config", "--local", "--get", key);
    } catch {
      throw new Error(`Set ${key} in this checkout with git config --local.`);
    }
  };
  const host = setting("relay.stagingHost");
  const domain = setting("relay.stagingDomain");
  if (!/^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$/.test(host)
    || domain.length > 253 || !/^(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z][a-z0-9-]{0,62}$/.test(domain)) {
    throw new Error("Set relay.stagingHost to an SSH alias and relay.stagingDomain to the exact HTTPS hostname.");
  }
  const bytes = api(`repos/${repo}/actions/artifacts/${candidate.archive.id}/zip`, true);
  verifyArchive(bytes, candidate.archive);
  if (git("rev-parse", "HEAD") !== head || git("symbolic-ref", "--short", "HEAD") !== branch
    || JSON.stringify(promotion(repo, number, branch, head)) !== JSON.stringify(candidate)) {
    throw new Error("The PR, checks, or artifact changed during download. Run again.");
  }

  const update = readFileSync(new URL("./staging-update.sh", import.meta.url), "utf8").replaceAll("\r\n", "\n");
  const remote = ["sudo -n /bin/bash -c", shellQuote(update), "relay-staging", domain,
    candidate.revision, candidate.archive.digest.slice(7)].join(" ");
  console.log(`Updating https://${domain}…`);
  command("ssh", ["-T", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes",
    "-o", "ConnectTimeout=10", "-o", "ForwardAgent=no", "-o", "ClearAllForwardings=yes", host, remote],
  { input: bytes, stdio: ["pipe", "inherit", "inherit"], timeout: 600_000 });
  console.log(`Staging is serving ${candidate.revision.slice(0, 12)} at https://${domain}.`);
}

if (import.meta.main) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(`Relay staging: ${error.message}`);
    process.exitCode = 1;
  }
}
