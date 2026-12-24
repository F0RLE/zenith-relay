import { expect, test } from "bun:test";
import { realpathSync } from "node:fs";
import { isAbsolute, relative, resolve, sep } from "node:path";

const web = resolve(import.meta.dir, "../../..");

function compilerInputs(project: string) {
  const result = Bun.spawnSync([
    process.execPath, resolve(web, "node_modules/typescript/bin/tsc"),
    "--project", resolve(web, project), "--listFilesOnly",
  ], { cwd: web, timeout: 25_000 });
  expect(result.exitCode, result.stderr.toString() || "tsc --listFilesOnly did not exit successfully").toBe(0);
  const files = result.stdout.toString().trim().split(/\r?\n/).filter(Boolean).map(path => realpathSync(path));
  expect(files).toContain(realpathSync(resolve(web, "src/main.tsx")));
  return files;
}

test("Hosted compiler inputs come only from Hosted web and shared frontend", () => {
  const allowed = [web, resolve(web, "../../shared/frontend")].map(path => realpathSync(path));
  const files = compilerInputs("tsconfig.json");
  const foreignInputs = files.filter(file => !allowed.some(root => {
    const path = relative(root, file);
    return path !== ".." && !path.startsWith(`..${sep}`) && !isAbsolute(path);
  }));
  expect(foreignInputs).toEqual([]);
}, 30_000);

test("the Hosted application does not depend on test code or fixture types", () => {
  const files = compilerInputs("tests/tsconfig.entry.json");
  for (const directory of ["tests", "../../shared/frontend/test-fixtures"]) {
    const prefix = realpathSync(resolve(web, directory)) + sep;
    expect(files.filter(file => file.startsWith(prefix))).toEqual([]);
  }
}, 30_000);
