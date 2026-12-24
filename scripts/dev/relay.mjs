import { setTimeout as sleep } from "node:timers/promises";
import { parseArgs } from "node:util";
import { acquireActivity } from "../lib/activity.mjs";
import { developmentEnv } from "../setup/environment.mjs";
import { hostedStack, profiles } from "./hosted.mjs";
import { Services } from "./processes.mjs";
import { session, sessionDir } from "./session.mjs";

const usage = `bun run dev [--watch]                      Desktop (Tauri)
bun run dev:hosted [--profile real|white|both] [--port 1440] [--setup-owner]
bun run dev:all [--profile real|white|both] [--port 1440] [--watch]
bun run dev:status | dev:restart [web|server|workers] | dev:stop

Use --plan to preview. Hosted defaults to real, all to both. White uses base + 10.
The foreground process owns only its own children. Ctrl+C stops the session.
--watch restarts Desktop on Rust edits. A full restart rebuilds Hosted and migrates.
web rebuilds just the website. server and workers recycle the current binaries.
--setup-owner runs only the temporary first-owner ceremony for one site.`;

export function parseDev([mode, ...args]) {
  if (mode === "restart" && args.length === 1 && ["web", "server", "workers"].includes(args[0])) {
    return { action: mode, target: args[0] };
  }
  if (["status", "stop", "restart"].includes(mode) && !args.length) return { action: mode };
  if (!["desktop", "hosted", "all"].includes(mode)) throw Error("Unknown command or unexpected arguments.");
  const { values } = parseArgs({ args, strict: true, options: {
    plan: { type: "boolean" },
    ...(mode !== "hosted" && { watch: { type: "boolean" } }),
    ...(mode !== "desktop" && { profile: { type: "string" }, port: { type: "string" } }),
    ...(mode === "hosted" && { "setup-owner": { type: "boolean" } }),
  } });
  const sites = mode === "desktop" ? [] : profiles(values.profile ?? (mode === "all" ? "both" : "real"), values.port ?? "1440");
  const setupOwner = Boolean(values["setup-owner"]);
  if (setupOwner && sites.length !== 1) throw Error("Select one profile for --setup-owner.");
  const desktop = mode !== "hosted";
  const description = [
    ...(desktop ? [`Desktop${values.watch ? " (watch)" : ""}`] : []),
    ...sites.map(({ name, ports }) => `${name} https://localhost:${ports.edge}${setupOwner ? "/setup/owner" : " (/admin, /app)"}`),
  ].join(" · ");
  return { sites, desktop, description, setupOwner, plan: values.plan, watch: values.watch,
    targets: sites.length && !setupOwner ? ["web", "server", "workers"] : [] };
}

async function supervise(options, owner) {
  let stopping = false;
  const stop = () => { stopping = true; };
  process.on("SIGINT", stop);
  process.on("SIGTERM", stop);
  try {
    while (!stopping) {
      const services = new Services();
      const buildEnv = developmentEnv();
      const hosted = options.sites.length && hostedStack({ ...options, dir: sessionDir, services, buildEnv });
      try {
        const ceremony = hosted && await hosted.start();
        const desktop = options.desktop && await services.start("Desktop", process.execPath,
          ["scripts/build/tauri-dev.mjs", ...(options.watch ? ["--watch"] : [])], { env: buildEnv, tree: true });
        const primary = desktop || ceremony;
        const ready = () => owner.update(true, [
          ...options.sites.map(site => `${site.name}:postgres`), ...services.children.keys(),
        ]);
        ready();
        console.log(`[dev] ${options.description}. Ctrl+C to stop.`);
        while (!stopping) {
          const request = owner.request();
          if (request === "stop") return;
          if (request === "restart") break;
          if (request) {
            await hosted.restart(request);
            ready();
          }
          if (primary?.done && primary.child.exitCode === 0) return;
          services.check();
          await sleep(200);
        }
      } finally {
        try { await services.close(); }
        finally { if (hosted) hosted.stop(); }
      }
    }
  } finally {
    process.off("SIGINT", stop);
    process.off("SIGTERM", stop);
  }
}

async function main(args) {
  if (args.includes("--help") || args.includes("-h")) return console.log(usage);
  let options;
  try { options = parseDev(args); }
  catch (error) { process.exitCode = 2; return console.error(`[dev] ${error.message}\n${usage}`); }
  if (options.plan) return console.log(`[dev] ${options.description}`);
  const manager = session();
  if (options.action) return console.log(`[dev] ${await manager.control(options.action, options.target)}`);
  const release = acquireActivity("dev");
  try {
    const owner = manager.claim(options.description, options.targets);
    try { await supervise(options, owner); } finally { owner.release(); }
  } finally { release(); }
}

if (import.meta.main) {
  try { await main(process.argv.slice(2)); }
  catch (error) { console.error(`[dev] ${error.message}`); process.exitCode = 1; }
}
