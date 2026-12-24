import { spawn, spawnSync } from "node:child_process";
import { mkdirSync, rmdirSync } from "node:fs";
import { createServer } from "node:net";
import { setTimeout as sleep } from "node:timers/promises";
import { root, windows } from "../setup/environment.mjs";
import { assertSafeCleanupPaths } from "../lib/safe-paths.mjs";

export function privateDirectory(dir) {
  assertSafeCleanupPaths(root, [dir]);
  mkdirSync(dir, { mode: 0o700 });
  // Node's mode argument does not set an ACL on Windows. Restrict only the
  // newly created directory, before writing any local secrets.
  if (!windows) return;
  try {
    run("Private development directory", "powershell.exe", [
      "-NoProfile", "-NonInteractive", "-Command", `
        $ErrorActionPreference = 'Stop'
        $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User
        $acl = [IO.Directory]::GetAccessControl($env:RELAY_PRIVATE_DIRECTORY)
        $acl.SetAccessRuleProtection($true, $false)
        $acl.SetAccessRule([Security.AccessControl.FileSystemAccessRule]::new($sid,'FullControl','ContainerInherit,ObjectInherit','None','Allow'))
        [IO.Directory]::SetAccessControl($env:RELAY_PRIVATE_DIRECTORY, $acl)
      `,
    ], { env: { ...process.env, RELAY_PRIVATE_DIRECTORY: dir }, verbose: true });
  } catch (error) {
    rmdirSync(dir); // Only the still-empty directory this call just created.
    throw error;
  }
}

export async function waitFor(label, probe, timeout = 30_000) {
  const end = Date.now() + timeout;
  do {
    if (await probe()) return;
    await sleep(150);
  } while (Date.now() < end);
  throw Error(`Timed out waiting for ${label}.`);
}

export function freePort(port) {
  return new Promise((resolve, reject) => {
    const socket = createServer();
    socket.once("error", () => reject(Error(`127.0.0.1:${port} is unavailable. Nothing on that port was stopped.`)));
    socket.listen(port, "127.0.0.1", () => socket.close(resolve));
  });
}

export function run(label, command, args, { env, cwd = root, input, verbose = false } = {}) {
  // A background postgres inherits pg_ctl's handles on Windows. A pipe
  // here would keep spawnSync waiting for EOF until the database shuts down.
  const result = spawnSync(command, args, {
    cwd, env, input, windowsHide: true, stdio: verbose ? "inherit" : input ? ["pipe", "ignore", "ignore"] : "ignore",
  });
  if (result.error || result.status !== 0) {
    // Do not print SQL, connection strings or arbitrary stderr from tools.
    throw Error(`${label} failed (${result.error?.code ?? result.status ?? result.signal}).`);
  }
}

// Only stop live direct children of this supervisor. No process names, PIDs
// loaded from disk or processes discovered by probing an occupied port.
export class Services {
  children = new Map();
  closing = false;
  async start(name, command, args, { cwd = root, env, ready, tree = false, quiet = false } = {}) {
    if (this.closing || this.children.has(name)) throw Error(`Cannot start ${name}.`);
    const child = spawn(command, args, {
      cwd, env, windowsHide: true, stdio: quiet ? "ignore" : ["ignore", "inherit", "inherit"],
      detached: tree && !windows, shell: false,
    });
    const record = { child, tree, done: false };
    this.children.set(name, record);
    child.once("error", error => { record.error = error.code; record.done = true; });
    child.once("exit", () => { record.done = true; });
    if (ready) await waitFor(name, async () => {
      this.check();
      return ready();
    });
    this.check();
    console.log(`[dev] ${name} ${ready ? "ready" : "started"}`);
    return record;
  }
  check() {
    if (this.closing) throw Error("Stop requested.");
    for (const [name, record] of this.children) {
      if (record.done) throw Error(`${name} exited (status ${record.error ?? record.child.exitCode ?? "unavailable"}).`);
    }
  }
  async stop(name) {
    const record = this.children.get(name);
    if (!record) return;
    const { child, tree } = record;
    if (!record.done && child.pid) {
      if (tree && windows) run(`stop ${name}`, "taskkill.exe", ["/T", "/PID", String(child.pid), "/F"]);
      else if (tree) process.kill(-child.pid, "SIGTERM");
      else child.kill("SIGTERM");
      await waitFor(`${name} shutdown`, () => record.done, 15_000);
    }
    this.children.delete(name);
  }
  async close() {
    this.closing = true;
    const errors = [];
    for (const name of [...this.children.keys()].reverse()) {
      try { await this.stop(name); } catch (error) { errors.push(error.message); }
    }
    if (errors.length) throw Error(errors.join("; "));
  }
}
