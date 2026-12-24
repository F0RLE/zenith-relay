import { readFileSync } from "node:fs";
import { get as http } from "node:http";
import { get as https } from "node:https";
import { join } from "node:path";
import { executable, localTools, root } from "../setup/environment.mjs";
import { instance } from "./database.mjs";
import { freePort, run } from "./processes.mjs";
import { assertSafeCleanupPaths } from "../lib/safe-paths.mjs";

export function profiles(profile, base) {
  if (!["real", "white", "both"].includes(profile)) throw Error("Expected --profile real, white or both.");
  const max = 65535 - 6 - (profile === "real" ? 0 : 10);
  if (!/^[1-9]\d{3,4}$/.test(base) || Number(base) < 1024 || Number(base) > max) {
    throw Error(`--port must be an integer from 1024 to ${max}.`);
  }
  return (profile === "both" ? ["real", "white"] : [profile]).map(name => {
    const edge = Number(base) + (name === "white" ? 10 : 0);
    return { name, ports: { edge, control: edge + 3, text: edge + 4, transfers: edge + 5, postgres: edge + 6 } };
  });
}

// The builder needs toolchain variables. Runtime processes do not inherit
// operator DSNs, proxy settings, edge switches or provider credentials.
export function localEnvironment(env) {
  const names = /^(path|home|user|username|userprofile|systemroot|windir|comspec|pathext|temp|tmp|tmpdir|lang|lc_all|localappdata|appdata)$/i;
  return Object.fromEntries(Object.entries(env).filter(([key]) => names.test(key)));
}

function reachable(port, path = "/health/ready", caPath) {
  return new Promise(resolve => {
    const options = { hostname: "127.0.0.1", port, path, agent: false, timeout: 1700 };
    if (caPath) {
      try { options.ca = readFileSync(caPath); } catch { return resolve(false); }
      options.servername = "localhost";
      options.headers = { Host: `localhost:${port}` };
    }
    const request = (caPath ? https : http)(options, response => {
      response.resume();
      resolve(response.statusCode === 200);
    });
    request.on("error", () => resolve(false));
    request.on("timeout", () => request.destroy());
  });
}

export function hostedStack({ sites, dir, services, buildEnv, setupOwner }) {
  const { pg, caddy } = localTools(buildEnv);
  if (!pg || !caddy) throw Error("PostgreSQL and Caddy are required. Run bun run doctor --hosted.");
  const env = localEnvironment(buildEnv);
  const target = join(root, "hosted/server/target");
  const server = join(target, "debug", executable("zenith-relay-hosted"));
  const dist = join(root, ".build/dev-web");
  const installations = sites.map(site => instance({
    ...site, dir: join(dir, `${site.name}-${site.ports.edge}`), server, pg, env,
  }));

  function buildWeb() {
    assertSafeCleanupPaths(root, [dist]);
    run("Hosted web build", process.execPath, ["run", "build", "--outDir", dist, "--emptyOutDir", "--logLevel", "warn"], {
      cwd: join(root, "hosted/web"), env: buildEnv, verbose: true,
    });
  }

  async function startBackend({ name, ports, database, vault }, part) {
    const control = part === "control";
    const role = control ? "runtime" : part === "text" ? "inference" : "vault";
    const args = control ? ["serve", "--web-dist", dist]
      : [`serve-${part}`, "--bind", `127.0.0.1:${ports[part]}`, "--vault-dir", vault];
    await services.start(`${name}:${part}`, server, args, {
      env: database(role), ready: () => reachable(ports[part]),
    });
  }

  async function startSite(site) {
    const { name, ports, origin, file, database } = site;
    site.start();
    const ca = file("edge/pki/authorities/local/root.crt");
    const edge = async (setup = false) => {
      const config = setup ? join(root, "scripts/dev/owner.Caddyfile") : join(root, "hosted/deploy/Caddyfile");
      await services.start(`${name}:https`, caddy, ["run", "--config", config, "--adapter", "caddyfile"], {
        cwd: file("edge"),
        env: {
          ...env, RELAY_EDGE_STATE: file("edge"), RELAY_EDGE_PORT: String(ports.edge),
          RELAY_EDGE_CONTROL_PORT: String(ports.control),
          RELAY_EDGE_TEXT_ROUTES: "relay_text", RELAY_EDGE_TEXT_PORT: String(ports.text),
          RELAY_EDGE_TRANSFER_ROUTES: "relay_transfers", RELAY_EDGE_TRANSFER_PORT: String(ports.transfers),
        },
        ready: () => reachable(ports.edge, setup ? "/setup/owner" : "/api/hosted/v1/public/config", ca),
      });
      console.log(`[dev] ${name} test CA: ${ca}`);
    };
    if (setupOwner) {
      // Never expose setup routes in the normal edge or skip passkey enrollment.
      const owner = await services.start(`${name}:owner`, server, [
        "setup-owner", "--web-dist", dist, "--code-dir", file("owner"),
      ], { env: database("setup"), ready: () => reachable(ports.control, "/setup/owner") });
      await edge(true);
      console.log(`[dev] Open ${origin}/setup/owner and use the private code file named by the server.`);
      return owner;
    }
    for (const part of ["control", "text", "transfers"]) await startBackend(site, part);
    await edge();
    console.log(`[dev] ${name}: ${origin}/admin  ${origin}/app`);
  }

  return {
    async start() {
      for (const { ports } of sites) for (const port of Object.values(ports)) await freePort(port);
      assertSafeCleanupPaths(root, [dist, target]);
      console.log("[dev] Building Hosted server and website once for the selected profiles…");
      run("Hosted Rust build", process.execPath, ["scripts/build/cargo.mjs", "build", "--locked", "--message-format=short",
        "--manifest-path", "hosted/server/Cargo.toml", "--bin", "zenith-relay-hosted", "--target-dir", target,
      ], { env: buildEnv, verbose: true });
      buildWeb();
      for (const site of installations) {
        services.check();
        const owner = await startSite(site);
        if (owner) return owner;
      }
    },
    async restart(target) {
      if (setupOwner) throw Error("Cannot recycle an owner ceremony.");
      if (target === "web") return buildWeb();
      const parts = { server: ["control"], workers: ["text", "transfers"] }[target];
      if (!parts) throw Error("Unknown Hosted component.");
      for (const site of installations) {
        for (const part of parts) {
          await services.stop(`${site.name}:${part}`);
          await freePort(site.ports[part]);
          await startBackend(site, part);
        }
      }
    },
    stop() {
      const failures = [];
      for (const site of installations) {
        try { site.stop(); } catch (error) { failures.push(`${site.name}: ${error.message}`); }
      }
      if (failures.length) throw Error(failures.join("; "));
    },
  };
}
