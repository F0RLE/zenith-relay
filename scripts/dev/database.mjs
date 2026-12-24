import { randomBytes } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { executable, root } from "../setup/environment.mjs";
import { assertSafeCleanupPaths } from "../lib/safe-paths.mjs";
import { privateDirectory, run } from "./processes.mjs";

const roles = ["migrator", "runtime", "setup", "inference", "vault"];
const save = (path, data) => writeFileSync(path, data, { mode: 0o600, flag: "wx" });
const random = () => randomBytes(32).toString("hex");

export function instance({ dir, ports, env, pg, server, name }) {
  const file = path => join(dir, path);
  const config = file("server.toml");
  const data = file("postgres");
  const bin = name => join(pg, executable(name));
  const origin = `https://localhost:${ports.edge}`;
  const operator = file("bootstrap");
  const vault = file("vault");
  const credentials = role => file(`${role}.dsn`);
  const database = role => ({
    ...env, ZENITH_RELAY_HOSTED_CONFIG: config, ZENITH_RELAY_HOSTED_DATABASE_URL_FILE: credentials(role),
    ...(role === "inference" && { ZENITH_RELAY_HOSTED_VAULT_DATABASE_URL_FILE: credentials("vault") }),
    ...(["inference", "vault"].includes(role) && { ZENITH_RELAY_HOSTED_VAULT_KEY_FILE: file("vault.key") }),
  });
  function sql(role, args, input) {
    const password = role === "bootstrap" ? readFileSync(operator, "utf8")
      : new URL(readFileSync(credentials(role), "utf8")).password;
    if (!/^[a-f0-9]{64}$/.test(password)) throw Error("Invalid local role file.");
    run(`Local ${role} SQL`, bin("psql"), [
      "-X", "-w", "-q", "-v", "ON_ERROR_STOP=1", "-h", "127.0.0.1", "-p", String(ports.postgres),
      "-U", `dev_${role}`, "-d", "postgres", ...args,
    ], { env: { ...env, PGPASSWORD: password }, input });
  }
  let started = false;
  const ctl = (...args) => run(`PostgreSQL ${args.at(-1)}`, bin("pg_ctl"), ["-D", data, "-w", "-t", "30", ...args], { env });
  function start() {
    assertSafeCleanupPaths(root, [dir, vault, data, file("edge"), file("owner")]);
    const fresh = !existsSync(dir);
    if (fresh) {
      privateDirectory(dir);
      for (const path of [vault, file("edge"), file("owner")]) mkdirSync(path, { mode: 0o700 });
      save(operator, random());
      save(file("vault.key"), randomBytes(32));
      for (const role of roles) save(credentials(role),
        `postgresql://dev_${role}:${random()}@127.0.0.1:${ports.postgres}/postgres?sslmode=disable`);
      save(config, `[server]\nbind = "127.0.0.1:${ports.control}"\npublic_origin = "${origin}"\nweb_api_intake = true\n`
        + `[auth]\nadmin_rp_id = "localhost"\n[database]\nconnect_timeout_ms = 3000\nlock_timeout_ms = 1000\nstatement_timeout_ms = 5000\n`
        + `[branding]\nname = "${name === "white" ? "White Label" : "Zenith Relay"}"\n`);
      run("initdb", bin("initdb"), ["-D", data, "-U", "dev_bootstrap", "-A", "scram-sha-256",
        "--no-locale", "-E", "UTF8", "--pwfile", operator], { env });
    } else if (!existsSync(file("initialized")) || readFileSync(file("initialized"), "utf8") !== origin) {
      throw Error(`Incomplete or different local installation at ${dir}. Inspect it before reusing it.`);
    }
    // Never use ambient database settings or an operator's server config.
    for (const role of roles) {
      const dsn = readFileSync(credentials(role), "utf8");
      if (!new RegExp(`^postgresql://dev_${role}:[a-f0-9]{64}@127\\.0\\.0\\.1:${ports.postgres}/postgres\\?sslmode=disable$`).test(dsn)) {
        throw Error("Refusing a non-development database.");
      }
    }
    const settings = Bun.TOML.parse(readFileSync(config, "utf8"));
    if (settings.server.bind !== `127.0.0.1:${ports.control}` || settings.server.public_origin !== origin) throw Error("Local server origin or bind changed.");
    ctl("-o", `-h 127.0.0.1 -p ${ports.postgres} -c unix_socket_directories= -c log_min_error_statement=panic`, "-l", file("postgres.log"), "start");
    started = true;
    if (fresh) {
      const logins = roles.map(role => `CREATE ROLE dev_${role} LOGIN PASSWORD '${new URL(readFileSync(credentials(role), "utf8")).password}';`);
      sql("bootstrap", [], `BEGIN;\n${logins.join("\n")}\nGRANT CREATE ON DATABASE postgres TO dev_migrator;\nCOMMIT;`);
      save(file("initialized"), origin);
    }
    run("Hosted migrations", server, ["migrate", ...(existsSync(file("workspace")) ? [] : ["--workspace"])],
      { env: database("migrator"), verbose: true });
    if (!existsSync(file("workspace"))) save(file("workspace"), origin);
    sql("migrator", [], "GRANT USAGE ON SCHEMA relay_hosted TO dev_runtime;\nGRANT SELECT ON relay_hosted.closed_installation, relay_hosted._sqlx_migrations TO dev_runtime;");
    for (const role of roles.slice(1)) {
      sql("migrator", ["-v", `${role}_role=dev_${role}`, "-f", join(root, "hosted/server", `${role}-grants.sql`)]);
    }
    console.log(`[dev] ${name}: PostgreSQL, migrations and role grants ready`);
  }
  return {
    start, database, origin, vault, file, ports, name,
    stop() { if (started) { ctl("-m", "fast", "stop"); started = false; } },
  };
}
