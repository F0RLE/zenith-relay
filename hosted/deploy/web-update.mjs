import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";
import { checkWebBuild } from "./build.mjs";

export const root = fileURLToPath(new URL("../../", import.meta.url));
const web = join(root, "hosted", "web");
export const hash = data => createHash("sha256").update(data).digest("hex");
const quote = value => `'${value.replaceAll("'", "'\\''")}'`;
export const setting = name => execFileSync("git", ["config", "--local", "--get", name], { cwd: root, encoding: "utf8" }).trim();
export function target() {
  const host = setting("relay.stagingHost"), domain = setting("relay.stagingDomain");
  if (!/^[\w][\w.-]{0,127}$/.test(host) || domain.length > 253 ||
    !/^(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z][a-z0-9-]{0,62}$/.test(domain)) throw Error("Invalid local SSH alias or domain.");
  return { host, domain };
}
export function checkPublicEnv() {
  if ([".env", ".env.local", ".env.production", ".env.production.local"].some(name => existsSync(join(web, name))) ||
    Object.keys(process.env).some(key => /^VITE_/i.test(key))) throw Error("Remove frontend .env files and VITE_* variables before building a public bundle.");
}
export function buildPublicFiles() {
  checkPublicEnv();
  const output = join(root, ".build", "hosted");
  mkdirSync(output, { recursive: true });
  const stage = mkdtempSync(join(output, "public-web-"));
  try {
    execFileSync(process.execPath, ["run", "build", "--outDir", stage.replaceAll("\\", "/"), "--no-emptyOutDir"], {
      cwd: web, env: { ...process.env, NODE_ENV: "production" }, stdio: "inherit",
    });
    checkWebBuild(stage);
    const files = Object.fromEntries(["index.html", ...["assets", "fonts"].flatMap(dir =>
      readdirSync(join(stage, dir)).sort().map(file => `${dir}/${file}`))].map(path =>
      [path, readFileSync(join(stage, path)).toString("base64")]));
    return gzipSync(Buffer.from(JSON.stringify(files)));
  } finally { rmSync(stage, { recursive: true, force: true }); }
}
export function send({ host, domain }, words, input) {
  const script = readFileSync(new URL("./web-update.py", import.meta.url), "utf8").replaceAll("\r\n", "\n");
  execFileSync("ssh", ["-T", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "ForwardAgent=no",
      "-o", "ClearAllForwardings=yes", "-o", "ConnectTimeout=10", host,
      `sudo -n /usr/bin/python3 -I -c ${quote(script)} ${[domain, ...words].map(quote).join(" ")}`],
    { input, stdio: ["pipe", "inherit", "inherit"], timeout: 600_000 });
}
function run(args) {
  const apply = args.length === 1 && args[0] === "--apply";
  if (args.length && !apply) throw Error("Use no options to check, or --apply to deploy.");
  const dest = target(), payload = buildPublicFiles();
  const contracts = ["openapi.yaml", "inference.openapi.yaml"].map(name =>
    hash(readFileSync(join(web, "../server", name), "utf8").replaceAll("\r\n", "\n")));
  console.log(`${apply ? "Deploy" : "Check"}: https://${dest.domain} · ${payload.length} compressed web bytes`);
  send(dest, [...contracts, hash(payload), "check"]);
  if (apply) send(dest, [...contracts, hash(payload), "apply"], payload);
}

if (import.meta.main) {
  try { run(process.argv.slice(2)); }
  catch (error) { console.error(error.status ? `Web deployment stopped (exit ${error.status}).` : error.message); process.exitCode = 1; }
}
