import { expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { hostedPackagePathspecs, requiresHostedPackages } from "./hosted-packages.mjs";

const paths = Bun.YAML.parse(readFileSync(new URL("../../../.github/workflows/hosted-installer.yml", import.meta.url), "utf8")).on.push.paths;

test("Hosted packaging accepts only the shared push filter's literal paths and directory trees", () => {
  expect(hostedPackagePathspecs([".bun-version", "hosted/**"])).toEqual([
    ":(top,literal).bun-version", ":(top,literal)hosted",
  ]);
  for (const invalid of [undefined, [], ["**/*.rs"], ["!hosted/**"], ["../hosted/**"], ["hosted/*"]]) {
    expect(() => hostedPackagePathspecs(invalid)).toThrow();
  }
});

test("the merge candidate requires packages for nested Hosted changes, renames and toolchain pins", () => {
  const parent = realpathSync(tmpdir());
  const cwd = mkdtempSync(join(parent, "relay-ci-hosted-"));
  const git = (...args) => {
    const result = spawnSync("git", ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
      "-c", "commit.gpgsign=false", "-c", "core.hooksPath=.git/no-hooks", ...args],
    { cwd, encoding: "utf8", windowsHide: true });
    expect(result.status, result.stderr).toBe(0);
    return result.stdout.trim();
  };
  const write = (name, value) => writeFileSync(join(cwd, name), value);
  const commit = () => { git("add", "--all"); git("commit", "-qm", "Fixture"); return git("rev-parse", "HEAD"); };
  try {
    git("init", "--quiet", "--initial-branch=fixture");
    mkdirSync(join(cwd, "hosted", "server"), { recursive: true });
    mkdirSync(join(cwd, "desktop"));
    write("hosted/server/example.rs", "// original\n");
    const initial = commit();
    git("switch", "-c", "desktop-pr");
    write("desktop/example.rs", "// Desktop-specific change\n");
    commit();
    git("switch", "fixture");
    git("merge", "--no-ff", "--no-edit", "desktop-pr");
    const desktop = git("rev-parse", "HEAD");
    expect(requiresHostedPackages(initial, paths, cwd)).toBe(false);
    write("hosted/server/example.rs", "// Hosted change\n");
    const hosted = commit();
    expect(requiresHostedPackages(desktop, paths, cwd)).toBe(true);
    git("mv", "hosted/server/example.rs", "desktop/renamed.rs");
    const moved = commit();
    expect(requiresHostedPackages(hosted, paths, cwd)).toBe(true);
    write(".bun-version", "1.2.3\n");
    commit();
    expect(requiresHostedPackages(moved, paths, cwd)).toBe(true);
    expect(() => requiresHostedPackages(initial, paths, cwd)).toThrow("expected base commit");
    expect(() => requiresHostedPackages("HEAD^1", paths, cwd)).toThrow("base SHA");
  } finally {
    if (realpathSync(cwd) === cwd && dirname(cwd) === parent) rmSync(cwd, { recursive: true, force: true });
  }
});
