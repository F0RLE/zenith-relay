import { expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { withZenithRustEnv } from "../lib/rust-env.mjs";
import { scope } from "../setup/environment.mjs";
import { localEnvironment } from "./hosted.mjs";
import { freePort, Services } from "./processes.mjs";
import { parseDev } from "./relay.mjs";
import { session } from "./session.mjs";

test("setup shares Core and fetches only the requested products", () => {
  expect(scope(["--desktop"]).rust).toEqual(["crates/relay-core", "desktop/src-tauri"]);
  expect(scope(["--hosted"]).rust).toEqual(["crates/relay-core", "hosted/server", "hosted/worker"]);
  expect(scope([]).frontends).toEqual(["desktop/frontend", "hosted/web"]);
  expect(() => scope(["--desktop", "--hosted"])).toThrow();
  expect(() => scope(["--wrong"])).toThrow();
});

test("native parallelism defaults to the tools and respects explicit settings", () => {
  const env = { ...process.env };
  delete env.CARGO_BUILD_JOBS;
  delete env.CMAKE_BUILD_PARALLEL_LEVEL;
  const automatic = withZenithRustEnv(env, { inspect: true });
  expect(automatic.CARGO_BUILD_JOBS).toBeUndefined();
  expect(automatic.CMAKE_BUILD_PARALLEL_LEVEL).toBeUndefined();
  const explicit = { CARGO_BUILD_JOBS: "7", CMAKE_BUILD_PARALLEL_LEVEL: "5" };
  expect(withZenithRustEnv({ ...env, ...explicit }, { inspect: true })).toMatchObject(explicit);
});

test("local sites have disjoint port ranges and enrollment is always explicit and single-site", () => {
  expect(parseDev(["desktop", "--watch"])).toMatchObject({ sites: [], desktop: true, watch: true, targets: [] });
  expect(parseDev(["hosted"]).sites.map(site => site.name)).toEqual(["real"]);
  const all = parseDev(["all"]);
  expect(all.desktop).toBe(true);
  expect(all.sites.map(site => site.ports.edge)).toEqual([1440, 1450]);
  expect(new Set(all.sites.flatMap(site => Object.values(site.ports))).size).toBe(10);
  expect(parseDev(["hosted", "--port", "65529"]).sites[0].ports.postgres).toBe(65535);
  const white = parseDev(["hosted", "--profile", "white", "--port", "65519", "--setup-owner"]);
  expect(white.sites[0].ports.postgres).toBe(65535);
  expect(white.targets).toEqual([]);
  for (const args of [
    ["hosted", "--profile", "both", "--setup-owner"], ["hosted", "--profile", "unknown"],
    ["all", "--setup-owner"], ["desktop", "--profile", "white"], ["all", "--port", "65520"],
    ["hosted", "--port", "1000"], ["hosted", "--port", "1234x"], ["restart", "other"],
  ]) expect(() => parseDev(args)).toThrow();
  for (const target of all.targets) expect(parseDev(["restart", target])).toEqual({ action: "restart", target });
});

test("runtime children do not inherit developer credentials, proxy or service configuration", () => {
  const keep = { Path: "tools", HOME: "home", TMP: "tmp" };
  expect(localEnvironment({
    ...keep, DATABASE_URL: "fixture", ZENITH_RELAY_HOSTED_CONFIG: "fixture", PGSERVICE: "fixture",
    ZENITH_RELAY_HOSTED_DATABASE_URL_FILE: "fixture", RELAY_EDGE_PORT: "443",
    HTTPS_PROXY: "fixture", http_proxy: "fixture", OPENAI_API_KEY: "fixture",
  })).toEqual(keep);
});

test("control waits for acknowledgement, rejects duplicates and never replays an old command", async () => {
  const workspace = mkdtempSync(join(tmpdir(), "relay-dev-"));
  const dir = join(workspace, "session");
  mkdirSync(dir);
  const manager = session(dir, workspace);
  try {
    expect(await manager.control("status")).toBe("Stopped.");
    await expect(manager.control("restart")).rejects.toThrow("No running");
    const owner = manager.claim("Hosted", ["workers"]);
    expect(() => manager.claim("another")).toThrow("already running");
    await expect(manager.control("restart")).rejects.toThrow("Wait for startup");
    owner.update(true, ["white:text"]);
    expect(await manager.control("status")).toContain("white:text");
    await expect(manager.control("restart", "web")).rejects.toThrow("cannot restart");
    const restart = manager.control("restart", "workers");
    await expect(manager.control("restart")).rejects.toThrow("pending");
    expect(owner.request()).toBe("workers");
    expect(manager.current().ready).toBe(false);
    await expect(manager.control("restart")).rejects.toThrow("Wait for startup");
    owner.update(true, ["white:text"]);
    expect(await restart).toBe("Restarted: workers");
    const stop = manager.control("stop");
    expect(owner.request()).toBe("stop");
    owner.release();
    const next = manager.claim("Desktop");
    expect(await stop).toBe("Stopped.");
    expect(next.request()).toBeUndefined();
    next.release();
  } finally { rmSync(workspace, { recursive: true, force: true }); }
});

test("busy ports are reported, and shutdown does not touch unrelated listeners", async () => {
  const listener = createServer();
  await new Promise((resolve, reject) => listener.once("error", reject).listen(0, "127.0.0.1", resolve));
  const services = new Services();
  try {
    await expect(freePort(listener.address().port)).rejects.toThrow("unavailable");
    const args = ["-e", "setInterval(() => {}, 1000)"];
    const child = await services.start("fixture", process.execPath, args, { quiet: true });
    await expect(services.start("fixture", process.execPath, args)).rejects.toThrow("Cannot start");
    await services.close();
    expect(child.done).toBe(true);
    expect(listener.listening).toBe(true);
  } finally {
    listener.close();
    await services.close();
  }
}, 20_000);
