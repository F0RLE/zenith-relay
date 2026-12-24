import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";

export function hostedPackagePathspecs(paths) {
  if (!Array.isArray(paths) || !paths.length) throw new Error("Missing Hosted packaging paths.");
  return paths.map((path) => {
    if (typeof path !== "string" || !/^[.\w-]+(?:\/[.\w-]+)*(?:\/\*\*)?$/.test(path)
      || path.split("/").some(part => part === "." || part === "..")) {
      throw new Error("Hosted packaging paths must be literal paths or end with /**.");
    }
    return `:(top,literal)${path.replace(/\/\*\*$/, "")}`;
  });
}

export function requiresHostedPackages(base, paths, cwd = process.cwd()) {
  if (!/^[a-f0-9]{40}$/.test(base ?? "")) throw new Error("Expected the pull request base SHA.");
  const pathspecs = hostedPackagePathspecs(paths);
  const git = (args) => spawnSync("git", args, { cwd, encoding: "utf8", windowsHide: true });
  const parent = git(["rev-parse", "--verify", "HEAD^1"]);
  if (parent.status !== 0 || parent.stdout.trim() !== base) {
    throw new Error("The checked-out merge candidate does not have the expected base commit.");
  }
  const diff = git(["diff", "--quiet", "--no-ext-diff", "--no-renames", base, "HEAD", "--", ...pathspecs]);
  if (diff.status === 0) return false;
  if (diff.status === 1) return true;
  throw new Error("Could not compare the Hosted build inputs with the PR base.");
}

if (import.meta.main) {
  try {
    const workflow = Bun.YAML.parse(readFileSync(new URL("../../../.github/workflows/hosted-installer.yml", import.meta.url), "utf8"));
    console.log(`required=${requiresHostedPackages(process.env.BASE_SHA, workflow.on.push.paths)}`);
  } catch (error) {
    console.error(`[hosted-packages] ${error.message}`);
    process.exitCode = 1;
  }
}
