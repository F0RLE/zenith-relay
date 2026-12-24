import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { buildHosted } from "./build.mjs";
import { buildPublicFiles, checkPublicEnv, hash, root, send, setting, target } from "./web-update.mjs";

const git = (...args) => execFileSync("git", args, { cwd: root, encoding: "utf8" }).trim();
// A cached native installer may only replace its web directory. Check everything
// that contributes to its shipped Rust executable, SQL, tooling and examples.
const nativeInputs = [
  ".cargo", "rust-toolchain.toml", "LICENSE", "crates/relay-core", "crates/relay-hosted-device", "crates/relay-vault-envelope",
  "hosted/server", "hosted/worker", "hosted/web/src/i18n/messages",
  // Only the operator guide is outside the bundle, not the API contracts or examples.
  ...["README", "OPERATIONS", "SUPPLY", "EXECUTION", "VERIFICATION"].map(name => `:(exclude)hosted/server/${name}.md`),
  "hosted/deploy/backup", "hosted/deploy/installer",
  "hosted/deploy/monitoring", "hosted/deploy/rolling", "hosted/deploy/systemd", "hosted/deploy/Caddyfile", "scripts/build/cargo.mjs", "scripts/lib/rust-env.mjs",
];

export function checkNativeInputs(revision) {
  if (!/^[a-f0-9]{40}$/.test(revision)) throw Error("Invalid installer revision.");
  const packager = text => text.trim().replaceAll("\r\n", "\n").replace("export function checkWebBuild(", "function checkWebBuild(");
  const samePackager = packager(git("show", `${revision}:hosted/deploy/build.mjs`)) ===
    packager(readFileSync(new URL("./build.mjs", import.meta.url), "utf8"));
  if (!samePackager || git("diff", "--no-ext-diff", "--name-only", revision, "--", ...nativeInputs)
    || git("ls-files", "--others", "--exclude-standard", "--", ...nativeInputs)) {
    throw Error("Native build inputs changed. Build the full working tree on Ubuntu 24.04 amd64; refusing stale server or workers.");
  }
}

export function installerArchive(bytes, expected) {
  if (!/^[a-f0-9]{64}$/.test(expected) || hash(bytes) !== expected) throw Error("Installer SHA-256 mismatch.");
  const offset = bytes.indexOf(Buffer.from([0x1f, 0x8b, 0x08]));
  if (offset < 1 || offset > 16_384) throw Error("Missing installer payload.");
  return bytes.subarray(offset);
}

function run(args) {
  if (args.length > 1 || args.some(arg => arg !== "--apply")) throw Error("Use no options to check, or --apply to deploy.");
  const apply = args.includes("--apply"), dest = target();
  checkPublicEnv();
  let archive, web = Buffer.alloc(0);
  if (process.platform === "linux" && process.arch === "x64") {
    const { artifact } = buildHosted({ withWeb: true, installer: true });
    archive = installerArchive(readFileSync(artifact.path), artifact.sha256);
  } else {
    const path = setting("relay.nativeInstaller"), checksum = setting("relay.nativeInstallerSha256");
    archive = installerArchive(readFileSync(path), checksum);
    const release = JSON.parse(execFileSync("tar", ["-xzOf", "-", "./release.json"], { input: archive, encoding: "utf8" }));
    if (release.dirty !== false || release.web !== "web" || release.server !== "server/zenith-relay-hosted") throw Error("Expected a clean, revision-pinned native installer.");
    checkNativeInputs(release.revision);
    web = buildPublicFiles();
    checkNativeInputs(release.revision);
    console.log(`Verified native server and workers ${release.revision.slice(0, 12)}; website built from this working tree.`);
  }
  const hashes = ["full", hash(archive), hash(web)];
  console.log(`Full Hosted ${apply ? "deploy" : "check"}: https://${dest.domain}`);
  send(dest, [...hashes, "full-check"]);
  if (!apply) return;
  const length = Buffer.alloc(4);
  length.writeUInt32BE(archive.length);
  send(dest, [...hashes, "full-apply"], Buffer.concat([length, archive, web]));
}

if (import.meta.main) {
  try { run(process.argv.slice(2)); }
  catch (error) { console.error(error.status ? `Full deployment stopped (exit ${error.status}).` : error.message); process.exitCode = 1; }
}
