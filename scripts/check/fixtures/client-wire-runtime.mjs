import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, realpath, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";

const LOOPBACK = "127.0.0.1";
const OUTPUT_LIMIT = 64 * 1024;

export function loopbackOrigin(value) {
  const url = new URL(value);
  if (url.protocol !== "http:" || url.hostname !== LOOPBACK || !url.port
    || url.pathname !== "/" || url.search || url.hash || url.username || url.password) {
    throw new Error("Select an explicit loopback HTTP origin");
  }
  return url.origin;
}

export function isolatedClientEnvironment(root, origin, parent = process.env) {
  const env = {};
  for (const key of ["SystemRoot", "SYSTEMROOT", "WINDIR", "COMSPEC", "PATH", "PATHEXT", "SystemDrive"]) {
    if (parent[key]) env[key] = parent[key];
  }
  return {
    ...env,
    HOME: root, USERPROFILE: root, APPDATA: join(root, "roaming"),
    LOCALAPPDATA: join(root, "local"), TEMP: root, TMP: root,
    HTTP_PROXY: origin, HTTPS_PROXY: origin, ALL_PROXY: origin,
    NO_PROXY: LOOPBACK, no_proxy: LOOPBACK, TERM: "dumb",
  };
}

export async function withLoopbackServer(server, run) {
  try {
    await once(server.listen(0, LOOPBACK), "listening");
    return await run(`http://${LOOPBACK}:${server.address().port}`);
  } finally {
    if (server.listening) await new Promise(resolve => {
      server.close(resolve);
      server.closeAllConnections?.();
    });
  }
}

export async function withWireFixture(name, server, run) {
  if (!/^[a-z]+$/.test(name)) throw new Error("Invalid wire fixture name");
  const prefix = `relay-${name}-wire-`;
  const parent = await realpath(tmpdir());
  const root = await mkdtemp(join(parent, prefix));
  try {
    return await withLoopbackServer(server, origin => run(root, origin));
  } finally {
    const resolved = await realpath(root);
    if (resolved !== root || dirname(resolved) !== parent || !basename(resolved).startsWith(prefix)) {
      throw new Error("Temporary probe cleanup containment failed");
    }
    await rm(resolved, { recursive: true });
  }
}

export function runClient({ cliPath, args, cwd, env, timeoutMs }) {
  return new Promise((resolve) => {
    const child = spawn(cliPath, args, { cwd, env, windowsHide: true, shell: false, stdio: ["ignore", "pipe", "pipe"] });
    let stdout = "", stderr = "", bytes = 0, failure = null;
    const timer = setTimeout(() => { failure ??= "client_timeout"; child.kill(); }, timeoutMs);
    const collect = (field, chunk) => {
      bytes += chunk.length;
      if (bytes > OUTPUT_LIMIT) { failure ??= "client_output_limit"; child.kill(); return; }
      if (field === "stdout") stdout += chunk.toString("utf8");
      else stderr += chunk.toString("utf8");
    };
    child.stdout?.on("data", (chunk) => collect("stdout", chunk));
    child.stderr?.on("data", (chunk) => collect("stderr", chunk));
    child.once("error", () => { failure ??= "client_spawn_failed"; });
    child.once("close", (code) => {
      clearTimeout(timer);
      resolve({ code, stdout, stderr, failure });
    });
  });
}
