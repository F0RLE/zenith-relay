import { existsSync, mkdirSync, readFileSync, readdirSync, unlinkSync, writeFileSync } from "node:fs";
import { randomUUID } from "node:crypto";
import { join } from "node:path";
import { repoRoot } from "./rust-env.mjs";
import { assertSafeCleanupPaths } from "./safe-paths.mjs";

// Readers can overlap (verify starts nested builds). A cleaner must acquire
// the exclusive marker first, then observe an empty set of readers.
export function acquireActivity(kind, root = repoRoot()) {
  const dir = join(root, ".build", "activity");
  assertSafeCleanupPaths(root, [dir]);
  mkdirSync(dir, { recursive: true });
  const exclusive = kind === "clean";
  const id = randomUUID();
  const path = join(dir, exclusive ? "clean" : `${process.pid}-${id}`);
  try {
    writeFileSync(path, id, { flag: "wx" });
  } catch (error) {
    if (error.code === "EEXIST") throw Error("Cleanup already locked. Check .build/activity before retrying.");
    throw error;
  }
  function release() {
    process.off("exit", release);
    if (existsSync(path) && readFileSync(path, "utf8") === id) unlinkSync(path);
  }
  process.once("exit", release);
  try {
    if (exclusive) {
      for (const entry of readdirSync(dir)) {
        if (entry === "clean") continue;
        const pid = /^(\d+)-[\da-f-]+$/.exec(entry)?.[1];
        if (pid) {
          try { process.kill(Number(pid), 0); }
          catch (error) { if (error.code === "ESRCH") continue; throw error; }
        }
        throw Error("Build, verification or development in progress; stop it before cleanup.");
      }
    } else if (existsSync(join(dir, "clean"))) throw Error("Cleanup in progress; retry after it finishes.");
    return release;
  } catch (error) {
    release();
    throw error;
  }
}
