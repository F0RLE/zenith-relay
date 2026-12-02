import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const hash = bytes => createHash("sha256").update(bytes).digest("hex");

export function requireInstallerTarget() {
  if (process.platform !== "linux" || process.arch !== "x64") {
    throw new Error("Build the .run on Ubuntu 24.04 x86-64.");
  }
  const os = readFileSync("/etc/os-release", "utf8");
  if (!/^ID="?ubuntu"?$/m.test(os) || !/^VERSION_ID="?24\.04"?$/m.test(os)) {
    throw new Error("Build the .run on Ubuntu 24.04 x86-64.");
  }
}

export function wrapArchive(archive) {
  const template = readFileSync(new URL("./runner.sh", import.meta.url), "utf8").replaceAll("\r\n", "\n");
  const header = template.replace("@PAYLOAD_SHA256@", hash(archive));
  if (!header.endsWith("\n") || !header.includes("@PAYLOAD_LINE@")) {
    throw new Error("Invalid installer header.");
  }
  return Buffer.concat([
    Buffer.from(header.replace("@PAYLOAD_LINE@", String(header.split("\n").length))),
    archive,
  ]);
}

export function packRun(bundle) {
  const release = JSON.parse(readFileSync(join(bundle, "release.json"), "utf8"));
  if (release.web !== "web" || release.server !== "server/zenith-relay-hosted"
      || !/^[0-9a-f]{40,64}$/.test(release.revision)) {
    throw new Error("Expected an Ubuntu Hosted bundle with its web build.");
  }
  const binary = readFileSync(join(bundle, release.server));
  if (binary.length < 64 || binary.subarray(0, 6).toString("hex") !== "7f454c460201"
      || binary.readUInt16LE(18) !== 62) {
    throw new Error("Expected a Linux x86-64 server executable.");
  }
  const tar = spawnSync("tar", ["--format=ustar", "-C", bundle, "-czf", "-", "."], {
    maxBuffer: 256 * 1024 * 1024, stdio: ["ignore", "pipe", "inherit"],
  });
  if (tar.error) throw tar.error;
  if (tar.status !== 0) throw new Error("Could not archive the Hosted bundle.");
  const bytes = wrapArchive(tar.stdout);
  const tag = release.dirty ? "-local" : "";
  const path = join(bundle, "..", `relay-hosted-${release.revision.slice(0, 12)}${tag}-${hash(bytes).slice(0, 12)}-linux-amd64.run`);
  writeFileSync(path, bytes, { flag: "wx", mode: 0o755 });
  return { path, sha256: hash(bytes) };
}
