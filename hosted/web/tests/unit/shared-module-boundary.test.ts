import { expect, test } from "bun:test";
import { realpathSync } from "node:fs";
import { isAbsolute, relative, resolve, sep } from "node:path";

test("Hosted compiler inputs come only from Hosted web and shared frontend", () => {
  const web = resolve(import.meta.dir, "../..");
  const allowed = [web, resolve(web, "../../shared/frontend")].map(path => realpathSync(path));
  const result = Bun.spawnSync([
    process.execPath, resolve(web, "node_modules/typescript/bin/tsc"),
    "--project", resolve(web, "tsconfig.json"), "--listFilesOnly",
  ], { cwd: web });
  expect(result.exitCode, result.stderr.toString()).toBe(0);
  const files = result.stdout.toString().trim().split(/\r?\n/).filter(Boolean).map(path => realpathSync(path));
  expect(files).toContain(realpathSync(resolve(web, "src/main.tsx")));
  const foreignInputs = files.filter(file => !allowed.some(root => {
    const path = relative(root, file);
    return path !== ".." && !path.startsWith(`..${sep}`) && !isAbsolute(path);
  }));
  expect(foreignInputs).toEqual([]);
});
