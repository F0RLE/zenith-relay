import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  constants, copyFileSync, lstatSync, mkdirSync, mkdtempSync, readFileSync,
  readdirSync, realpathSync, renameSync, rmdirSync, rmSync, unlinkSync, writeFileSync,
} from "node:fs";
import { basename, dirname, isAbsolute, join, resolve } from "node:path";
import { acquireActivity } from "../../scripts/lib/activity.mjs";
import { repoRoot } from "../../scripts/lib/rust-env.mjs";
import { packRun, requireInstallerTarget } from "./installer/pack.mjs";

const server = "hosted/server";
const binary = "zenith-relay-hosted";
const serverFiles = [
  "config.example.toml", "openapi.yaml", "inference.openapi.yaml",
  "backup-monitor-grants.sql", "image-operator-grants.sql", "inference-grants.sql",
  "model-monitor-grants.sql", "owner-recovery-grants.sql", "payment-grants.sql",
  "qualification-grants.sql", "runtime-grants.sql", "setup-grants.sql",
  "vault-backup-grants.sql", "vault-grants.sql",
];
const publicFiles = [
  "fonts/GolosText-variable.ttf", "fonts/OFL-GolosText.txt", "fonts/README.md",
];
const monitoringConfigs = [
  "alertmanager.yml", "alerts.yml", "backup-alerts.yml", "backup-scrapes.yml",
  "blackbox.yml", "prometheus.yml", "rolling-worker-scrapes.yml",
  "worker-alerts.yml", "worker-scrapes.yml",
];
const systemdConfigs = [
  "relay-hosted.target", "relay-hosted-web.service", "relay-hosted-api@.service",
  "relay-hosted-users.conf", "relay-hosted-backup.service", "relay-hosted-backup.timer",
  "relay-hosted-account-backup.service", "relay-hosted-account-backup.timer",
];
const installerFiles = [
  "Caddyfile", "db.py", "grants.sql", "install.sh", "manage.sh", "preflight.py", "users.conf",
  "relay-hosted-edge.service", "relay-hosted-recover.service", "relay-hosted-recover.timer",
  "relay-hosted-qualifier@.service", "relay-hosted-text@.service",
  "relay-hosted-setup.service", "relay-hosted-transfers@.service", "relay-hosted-web@.service",
];
const usage = "Usage: bun run hosted:build [--with-web | --installer]";

export function parseArgs(args) {
  if (args.length === 0) return { withWeb: false };
  if (args.length === 1 && args[0] === "--with-web") return { withWeb: true };
  if (args.length === 1 && args[0] === "--installer") return { withWeb: true, installer: true };
  if (args.length === 1 && ["--help", "-h"].includes(args[0])) return { help: true };
  throw new Error(usage);
}

function runCommand(command, args, { cwd, capture = false, env = process.env } = {}) {
  const result = spawnSync(command, args, {
    cwd, env, encoding: "utf8", maxBuffer: 8 * 1024 * 1024,
    stdio: ["ignore", capture ? "pipe" : "inherit", "inherit"], windowsHide: true,
  });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(`${basename(command)} failed (${result.signal ?? result.status}).`);
  return result.stdout;
}

function checkout(run, root) {
  const read = (...args) => run("git", args, { cwd: root, capture: true }).trim();
  return {
    revision: read("rev-parse", "--verify", "HEAD"),
    dirty: read("status", "--porcelain", "--untracked-files=normal") !== "",
  };
}

function executableFromBuild(output, manifest, name = binary) {
  const paths = new Set();
  for (const line of output.split(/\r?\n/)) {
    if (!line.startsWith("{")) continue;
    const row = JSON.parse(line);
    if (row.reason === "compiler-artifact" && row.target?.name === name
      && row.target.kind.includes("bin") && isAbsolute(row.executable ?? "")
      && resolve(row.manifest_path) === manifest) paths.add(resolve(row.executable));
  }
  if (paths.size !== 1) throw new Error("Expected one Hosted server executable from Cargo.");
  return [...paths][0];
}

function makeDirectory(path) {
  try {
    mkdirSync(path, { mode: 0o700 });
  } catch (error) {
    if (error.code !== "EEXIST") throw error;
  }
  if (!lstatSync(path).isDirectory()) throw new Error("Hosted output must use ordinary directories.");
  return path;
}

function copyFile(from, to) {
  if (!lstatSync(from).isFile()) throw new Error(`Expected a regular file: ${basename(from)}`);
  copyFileSync(from, to, constants.COPYFILE_EXCL);
}

function bundleFiles(directory, prefix = "") {
  return readdirSync(directory, { withFileTypes: true }).flatMap(entry => {
    if (/[\x00-\x1f\x7f\\]/.test(entry.name)) throw new Error("Unsupported bundle filename.");
    const name = prefix + entry.name;
    if (entry.isDirectory()) return bundleFiles(join(directory, entry.name), `${name}/`);
    if (!entry.isFile()) throw new Error(`Not a bundle file: ${name}`);
    return [name];
  });
}

function sha256(bytes) {
  return createHash("sha256").update(bytes).digest("hex");
}

export function checkWebBuild(dist) {
  const manifestName = ".vite/manifest.json";
  const files = new Set(bundleFiles(dist));
  if (!files.has(manifestName)) throw new Error("Missing Hosted web build manifest.");
  const manifest = JSON.parse(readFileSync(join(dist, manifestName), "utf8"));
  if (manifest["index.html"]?.isEntry !== true) throw new Error("Missing Hosted web entry.");
  const expected = new Set(["index.html", manifestName, ...publicFiles]);
  for (const [source, chunk] of Object.entries(manifest)) {
    if ((chunk.isEntry && source !== "index.html") || /(?:^|\/)(?:preview\/|Preview[^/]*\.tsx?$)/.test(source)) {
      throw new Error(`Unexpected Hosted web entry: ${source}`);
    }
    for (const file of [chunk.file, ...(chunk.css ?? []), ...(chunk.assets ?? [])]) {
      if (typeof file !== "string" || !/^assets\/[a-z0-9_.-]+$/i.test(file) || file.endsWith(".map")) {
        throw new Error("Invalid Hosted web asset path.");
      }
      expected.add(file);
    }
  }
  for (const file of files) {
    if (!expected.has(file)) throw new Error(`Unexpected Hosted web file: ${file}`);
  }
  for (const file of expected) {
    if (!files.has(file)) throw new Error(`Missing Hosted web file: ${file}`);
  }
  unlinkSync(join(dist, manifestName));
  rmdirSync(join(dist, ".vite"));
}

export function buildHosted({ withWeb, installer = false, root = repoRoot(), run = runCommand }) {
  if (installer) {
    requireInstallerTarget();
    if (!withWeb) throw new Error("The installer needs the matching Hosted web build.");
  }
  root = realpathSync(root);
  const initial = checkout(run, root);
  const manifest = join(root, server, "Cargo.toml");
  const cargoOutput = run(process.execPath, [
    "scripts/build/cargo.mjs", "build", "--locked", "--release", "--manifest-path", manifest,
    "--bin", binary, "--message-format=json-render-diagnostics",
  ], { cwd: root, capture: true });
  const executable = executableFromBuild(cargoOutput, manifest);
  const output = makeDirectory(join(makeDirectory(join(root, ".build")), "hosted"));
  const bundle = mkdtempSync(join(output, "bundle-"));
  try {
    return stageBundle({ root, run, withWeb, installer, initial, executable, bundle });
  } catch (error) {
    if (dirname(bundle) === output && realpathSync(bundle) === bundle) {
      rmSync(bundle, { recursive: true });
    }
    throw error;
  }
}

function stageBundle({ root, run, withWeb, installer, initial, executable, bundle }) {
  const serverDir = makeDirectory(join(bundle, "server"));
  const entry = `server/${basename(executable)}`;
  copyFile(executable, join(bundle, entry));
  // Check the staged executable without reading configuration or opening a listener.
  run(join(bundle, entry), ["--help"], { cwd: serverDir, capture: true });

  const sources = join(root, server);
  for (const name of serverFiles) {
    copyFile(join(sources, name), join(serverDir, name));
  }
  const deployDir = makeDirectory(join(bundle, "deploy"));
  const deploySource = join(root, "hosted", "deploy");
  copyFile(join(deploySource, "Caddyfile"), join(deployDir, "Caddyfile"));
  const systemdDir = makeDirectory(join(deployDir, "systemd"));
  for (const name of systemdConfigs) {
    copyFile(join(deploySource, "systemd", name), join(systemdDir, name));
  }
  const monitorDir = makeDirectory(join(deployDir, "monitoring"));
  for (const name of monitoringConfigs) {
    copyFile(join(deploySource, "monitoring", name), join(monitorDir, name));
  }
  const backupDir = makeDirectory(join(deployDir, "backup"));
  for (const name of ["pgbackrest.conf", "postgresql-archive.conf"]) {
    copyFile(join(deploySource, "backup", name), join(backupDir, name));
  }
  if (installer) {
    const worker = "zenith-relay-worker";
    const manifest = join(root, "hosted", "worker", "Cargo.toml");
    const built = run(process.execPath, [
      "scripts/build/cargo.mjs", "build", "--locked", "--release", "--manifest-path", manifest,
      "--bin", worker, "--message-format=json-render-diagnostics",
    ], { cwd: root, capture: true });
    const standalone = join(serverDir, worker);
    copyFile(executableFromBuild(built, manifest, worker), standalone);
    run(standalone, ["--help"], { cwd: serverDir, capture: true });
    const installerDir = makeDirectory(join(deployDir, "installer"));
    for (const name of installerFiles) {
      copyFile(join(deploySource, "installer", name), join(installerDir, name));
    }
    const rollingDir = makeDirectory(join(deployDir, "rolling"));
    for (const name of ["rollout.sh", "version"]) {
      copyFile(join(deploySource, "rolling", name), join(rollingDir, name));
    }
  }
  copyFile(join(root, "LICENSE"), join(bundle, "LICENSE"));

  if (withWeb) {
    const cwd = join(root, "hosted", "web");
    const dist = makeDirectory(join(bundle, "web"));
    run(process.execPath, ["install", "--frozen-lockfile"], { cwd });
    run(process.execPath, ["run", "build", "--outDir", dist, "--no-emptyOutDir"], {
      cwd, env: { ...process.env, NODE_ENV: "production" },
    });
    checkWebBuild(dist);
  }

  const final = checkout(run, root);
  if (initial.revision !== final.revision) throw new Error("Checkout changed during the Hosted build.");
  const metadata = {
    format: 1, revision: final.revision, dirty: initial.dirty || final.dirty,
    server: entry, web: withWeb ? "web" : null,
    control_contract: "server/openapi.yaml",
  };
  writeFileSync(join(bundle, "release.json"), `${JSON.stringify(metadata, null, 2)}\n`, { flag: "wx" });
  const sums = bundleFiles(bundle).sort().map(name => `${sha256(readFileSync(join(bundle, name)))}  ${name}\n`).join("");
  writeFileSync(join(bundle, ".SHA256SUMS.tmp"), sums, { flag: "wx" });
  renameSync(join(bundle, ".SHA256SUMS.tmp"), join(bundle, "SHA256SUMS"));
  const artifact = installer ? packRun(bundle) : undefined;
  return { bundle, digest: sha256(sums), dirty: metadata.dirty, artifact };
}

if (import.meta.main) {
  try {
    const args = parseArgs(process.argv.slice(2));
    if (args.help) console.log(usage);
    else {
      acquireActivity("build");
      const { bundle, digest, dirty, artifact } = buildHosted(args);
      console.log(`Hosted bundle: ${bundle}\nSHA256SUMS digest: ${digest}`);
      if (artifact) console.log(`Installer: ${artifact.path}\nInstaller SHA-256: ${artifact.sha256}`);
      if (dirty) console.log("Working tree has changes; use this bundle for local verification.");
    }
  } catch (error) {
    console.error(`[hosted:build] ${error.message}`);
    process.exitCode = 1;
  }
}
