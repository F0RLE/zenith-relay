import { randomUUID } from "node:crypto";
import { existsSync, linkSync, mkdirSync, readFileSync, renameSync, unlinkSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { root } from "../setup/environment.mjs";
import { assertSafeCleanupPaths } from "../lib/safe-paths.mjs";
import { privateDirectory, waitFor } from "./processes.mjs";

export const sessionDir = join(root, ".dev-data/dev");

// Commands are requests to the foreground process, not instructions to kill
// a PID. A new run has a fresh ID and never consumes an old stop request.
export function session(dir = sessionDir, workspace = root) {
  assertSafeCleanupPaths(workspace, [dir]);
  const lock = join(dir, "session.json");
  function current() {
    let data;
    try { data = JSON.parse(readFileSync(lock, "utf8")); }
    catch (error) { if (error.code === "ENOENT") return; throw Error("Cannot read local dev session."); }
    if (!/^[0-9a-f-]{36}$/.test(data?.id) || !Number.isSafeInteger(data.pid) || data.pid < 1) {
      throw Error("Invalid local dev session.");
    }
    try { process.kill(data.pid, 0); }
    catch { throw Error(`Stale dev session. Check local processes before removing ${lock}.`); }
    return data;
  }
  function claim(description, targets = []) {
    mkdirSync(dirname(dir), { recursive: true });
    if (!existsSync(dir)) privateDirectory(dir);
    const id = randomUUID();
    const file = join(dir, `${id}.command`);
    const state = { id, pid: process.pid, description, targets, generation: 0, ready: false };
    try { writeFileSync(lock, JSON.stringify(state), { flag: "wx", mode: 0o600 }); }
    catch (error) {
      if (error.code !== "EEXIST") throw error;
      current();
      throw Error("Development already running. Use bun run dev:status or dev:stop.");
    }
    return {
      update(ready, components = []) {
        state.ready = ready;
        state.components = components;
        if (ready) state.generation++;
        const tmp = join(dir, `${id}.tmp`);
        writeFileSync(tmp, JSON.stringify(state), { flag: "wx", mode: 0o600 });
        renameSync(tmp, lock);
      },
      request() {
        if (!existsSync(file)) return;
        const op = readFileSync(file, "utf8");
        if (op !== "stop" && op !== "restart" && !targets.includes(op)) throw Error("Invalid dev command.");
        // Mark the transition before freeing the command slot. A subsequent
        // restart must not mistake an earlier command's completion for its own.
        this.update(false);
        unlinkSync(file);
        return op;
      },
      release() {
        if (current()?.id === id) unlinkSync(lock);
        if (existsSync(file)) unlinkSync(file);
      },
    };
  }
  async function control(action, target) {
    const active = current();
    if (!active) {
      if (action === "restart") throw Error("No running development session to restart.");
      return "Stopped.";
    }
    if (action === "status") return [
      `${active.ready ? "Running" : "Starting or stopping"}: ${active.description}`,
      ...(active.components ?? []),
    ].join("\n  ");
    if (target && !active.targets?.includes(target)) throw Error(`This session cannot restart ${target}.`);
    if (action === "restart" && !active.ready) throw Error("Wait for startup to finish.");
    // Publish a complete request without overwriting a concurrent command.
    const tmp = join(dir, `${randomUUID()}.request`);
    const pending = join(dir, `${active.id}.command`);
    writeFileSync(tmp, target ?? action, { flag: "wx", mode: 0o600 });
    try { linkSync(tmp, pending); }
    catch (error) {
      if (error.code === "EEXIST") throw Error("Another command is pending.");
      throw error;
    } finally { unlinkSync(tmp); }
    await waitFor(action, () => {
      const now = current();
      if (action === "stop") return now?.id !== active.id;
      if (now?.id !== active.id) throw Error("Restart failed. Check the development terminal.");
      return now.ready && now.generation > active.generation && !existsSync(pending);
    }, action === "restart" ? 600_000 : 90_000);
    return action === "stop" ? "Stopped." : `Restarted: ${target ?? active.description}`;
  }
  return { claim, control, current };
}
