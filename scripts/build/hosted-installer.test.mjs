import { test, expect } from "bun:test";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { packRun } from "../../hosted/deploy/installer/pack.mjs";

const hash = bytes => createHash("sha256").update(bytes).digest("hex");
const bash = process.platform === "win32" ? "bash.exe" : "bash";
const canRunBash = (process.platform === "linux" || process.env.RELAY_TEST_BASH === "1")
  && Bun.which(bash);

function withPackageFixture(run) {
  const temp = realpathSync(tmpdir());
  const root = mkdtempSync(join(temp, "relay-installer-test-"));
  try {
    run(root);
  } finally {
    const resolved = realpathSync(root);
    if (dirname(resolved) !== temp || !basename(resolved).startsWith("relay-installer-test-")) {
      throw new Error("Unexpected installer fixture directory.");
    }
    rmSync(resolved, { recursive: true, force: true });
  }
}

function verify(root, program) {
  const result = spawnSync(bash, [program, "--check"], {
    cwd: root, encoding: "utf8", timeout: 20_000,
  });
  if (result.error) throw result.error;
  return result;
}

test.skipIf(!canRunBash || !Bun.which("tar"))("the .run verifies its archive and manifest without installing", () => {
  withPackageFixture(root => {
    const bundle = join(root, "bundle");
    mkdirSync(join(bundle, "server"), { recursive: true });
    mkdirSync(join(bundle, "web"));
    const payload = {
      "release.json": JSON.stringify({ revision: "a1".repeat(20), dirty: true,
        web: "web", server: "server/zenith-relay-hosted" }),
      "web/index.html": "fixture",
      "server/zenith-relay-hosted": Buffer.alloc(64),
    };
    const elf = payload["server/zenith-relay-hosted"];
    elf.set([127, 69, 76, 70, 2, 1]);
    elf.writeUInt16LE(62, 18);
    for (const [name, bytes] of Object.entries(payload)) writeFileSync(join(bundle, name), bytes);
    writeFileSync(join(bundle, "SHA256SUMS"),
      Object.entries(payload).map(([name, bytes]) => `${hash(bytes)}  ${name}\n`).join(""));
    const artifact = packRun(bundle);
    const bytes = readFileSync(artifact.path);
    expect(hash(bytes)).toBe(artifact.sha256);
    expect(basename(artifact.path)).toEndWith("-linux-amd64.run");
    const run = path => verify(root, basename(path));
    const good = run(artifact.path);
    if (good.status !== 0) throw new Error(good.stderr || good.error?.message || "installer failed");
    expect(good.stdout).toContain("Installer payload verified.");

    const damaged = join(root, "damaged.run");
    bytes[bytes.length - 1] ^= 0xff;
    writeFileSync(damaged, bytes);
    const bad = run(damaged);
    expect(bad.status).not.toBe(0);
    expect(bad.stderr).toContain("Installer payload checksum mismatch.");

    writeFileSync(join(bundle, "web/index.html"), "different");
    const stale = run(packRun(bundle).path);
    expect(stale.status).not.toBe(0);
    expect(stale.stderr).toContain("Installer file checksum mismatch.");
  });
});

test.skipIf(!canRunBash)("the Compose installer checks the package before requiring Docker", () => {
  withPackageFixture(root => {
    const payload = {
      "install.sh": readFileSync(new URL("../../hosted/deploy/compose/install.sh", import.meta.url)),
      "compose.yaml": "services: {}\n",
      "Caddyfile": "fixture\n",
      "relay-hosted-image.tar.gz": "synthetic image",
      "rollout.sh": "fixture\n",
      "version": readFileSync(new URL("../../hosted/deploy/rolling/version", import.meta.url)),
      "release-info": `arm64\nrelay-hosted:${"ab".repeat(12)}-arm64\nsha256:${"12".repeat(32)}\n`,
    };
    const stage = () => {
      for (const [name, bytes] of Object.entries(payload)) writeFileSync(join(root, name), bytes);
      writeFileSync(join(root, "SHA256SUMS"),
        Object.entries(payload).map(([name, bytes]) => `${hash(bytes)}  ${name}\n`).join(""));
    };
    stage();
    const good = verify(root, "install.sh");
    if (good.status !== 0) throw new Error(good.stderr || "Compose verification failed");
    expect(good.stdout).toContain("Compose package verified.");

    writeFileSync(join(root, "compose.yaml"), "services: {db: {ports: []}}");
    const changed = verify(root, "install.sh");
    expect(changed.status).not.toBe(0);
    expect(changed.stderr).toContain("Package checksum mismatch");

    payload["release-info"] = payload["release-info"].replace("-arm64", "-amd64");
    stage();
    const wrongArch = verify(root, "install.sh");
    expect(wrongArch.status).not.toBe(0);
    expect(wrongArch.stderr).toContain("Invalid package metadata.");

    payload["release-info"] = payload["release-info"].replace("-amd64", "-arm64");
    payload.version = "1\n";
    stage();
    expect(verify(root, "install.sh").stderr).toContain("Expected a layout 2 Compose package.");
  });
});
