import { expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { buildHosted, parseArgs } from "../../hosted/deploy/build.mjs";

const revision = "ab".repeat(20);
const program = process.platform === "win32" ? "zenith-relay-hosted.exe" : "zenith-relay-hosted";
const systemdFiles = ["relay-hosted-account-backup.service", "relay-hosted-account-backup.timer",
  "relay-hosted-api@.service", "relay-hosted-backup.service",
  "relay-hosted-backup.timer", "relay-hosted-users.conf", "relay-hosted-web.service", "relay-hosted.target"];

function systemdFile(name) {
  return readFileSync(new URL(`../../hosted/deploy/systemd/${name}`, import.meta.url), "utf8");
}

function withFixture(check, { webFault, changedRevision = false, dirty = false } = {}) {
  const temp = realpathSync(tmpdir());
  const root = mkdtempSync(join(temp, "relay-hosted-bundle-"));
  try {
    const server = join(root, "hosted", "server");
    const web = join(root, "hosted", "web");
    const deploy = join(root, "hosted", "deploy");
    const manifest = join(server, "Cargo.toml");
    const executable = join(root, program);
    mkdirSync(server, { recursive: true });
    mkdirSync(join(web, "dist"), { recursive: true });
    mkdirSync(deploy);
    writeFileSync(join(deploy, "Caddyfile"), "qualification edge");
    const systemd = join(deploy, "systemd");
    mkdirSync(systemd);
    for (const file of systemdFiles) writeFileSync(join(systemd, file), systemdFile(file));
    writeFileSync(join(systemd, "private.conf"), "not part of the bundle");
    const monitoring = join(deploy, "monitoring");
    mkdirSync(monitoring);
    for (const file of ["alertmanager.yml", "alerts.yml", "backup-alerts.yml", "backup-scrapes.yml",
      "blackbox.yml", "prometheus.yml", "rolling-worker-scrapes.yml", "worker-alerts.yml", "worker-scrapes.yml",
      "alerts.test.yml", "backup-alerts.test.yml", "worker-alerts.test.yml",
      "receiver-url", "receiver-token"]) {
      writeFileSync(join(monitoring, file), file);
    }
    const backup = join(deploy, "backup");
    mkdirSync(backup);
    for (const file of ["pgbackrest.conf", "postgresql-archive.conf", "private.conf"]) {
      writeFileSync(join(backup, file), file);
    }
    for (const file of ["config.example.toml", "openapi.yaml", "inference.openapi.yaml",
      "backup-monitor-grants.sql", "image-operator-grants.sql", "inference-grants.sql",
      "model-monitor-grants.sql", "owner-recovery-grants.sql", "payment-grants.sql",
      "qualification-grants.sql", "runtime-grants.sql", "setup-grants.sql",
      "vault-backup-grants.sql", "vault-grants.sql", "scratch-grants.sql", "private.toml"]) {
      writeFileSync(join(server, file), file);
    }
    writeFileSync(join(root, "LICENSE"), "license");
    writeFileSync(executable, "built executable");
    writeFileSync(join(web, "dist", "stale.html"), "stale build");
    let headReads = 0;
    const calls = [];
    const run = (command, args, { cwd, env }) => {
      calls.push({ command, args, cwd, nodeEnv: env?.NODE_ENV });
      if (command === "git") {
        if (args[0] === "rev-parse") return changedRevision && headReads++ ? "cd".repeat(20) : revision;
        return dirty ? " M hosted/server/src/main.rs\n" : "";
      }
      if (args[0] === "scripts/build/cargo.mjs") {
        const artifact = {
          reason: "compiler-artifact", target: { kind: ["bin"], name: "zenith-relay-hosted" },
          executable, manifest_path: manifest,
        };
        return [
          { ...artifact, manifest_path: join(root, "other", "Cargo.toml"), executable: join(root, "wrong") },
          artifact,
        ].map(row => JSON.stringify(row)).join("\n");
      }
      if (args[0] === "--help" || args[0] === "install") return "";
      if (webFault === "build") throw new Error("synthetic web build failure");
      const dist = args[3];
      for (const dir of ["assets", "fonts", ".vite"]) mkdirSync(join(dist, dir));
      writeFileSync(join(dist, "index.html"), "<html>built website</html>");
      writeFileSync(join(dist, "assets", "app.js"), "built script");
      writeFileSync(join(dist, "assets", "inference.openapi-example.yaml"), readFileSync(join(server, "inference.openapi.yaml")));
      for (const file of ["GolosText-variable.ttf", "OFL-GolosText.txt", "README.md"]) {
        writeFileSync(join(dist, "fonts", file), file);
      }
      const webManifest = {
        "index.html": { file: "assets/app.js", isEntry: true, assets: ["assets/inference.openapi-example.yaml"] },
      };
      if (webFault === "extra") writeFileSync(join(dist, "fonts", "debug.log"), "synthetic development log");
      if (webFault === "unexpected-entry") webManifest["src/unexpected.tsx"] = { file: "assets/unexpected.js", isEntry: true };
      if (webFault === "preview") webManifest["src/preview/PreviewApp.tsx"] = { file: "assets/preview.js" };
      if (webFault === "map") webManifest["index.html"].assets.push("assets/app.js.map");
      if (webFault === "missing") webManifest["index.html"].css = ["assets/missing.css"];
      writeFileSync(join(dist, ".vite", "manifest.json"), JSON.stringify(webManifest));
      return "";
    };
    check({ root, run, calls, web });
  } finally {
    const resolved = realpathSync(root);
    if (dirname(resolved) !== temp || !basename(resolved).startsWith("relay-hosted-bundle-")) {
      throw new Error("Unexpected fixture directory.");
    }
    rmSync(resolved, { recursive: true, force: true });
  }
}

test("Hosted defaults to the server; site and Ubuntu installer builds are explicit", () => {
  expect(parseArgs([])).toEqual({ withWeb: false });
  expect(parseArgs(["--with-web"])).toEqual({ withWeb: true });
  expect(parseArgs(["--installer"])).toEqual({ withWeb: true, installer: true });
  expect(() => parseArgs(["--outDir", ".."])).toThrow("Usage:");
  withFixture(({ root, run, calls, web }) => {
    const { bundle } = buildHosted({ root, run, withWeb: false });
    expect(calls.some(call => call.cwd === web)).toBe(false);
    const cargo = calls.find(call => call.args[0] === "scripts/build/cargo.mjs");
    expect(cargo.args).toContain("--locked");
    expect(cargo.args).toContain("--release");
    expect(readFileSync(join(bundle, "server", program), "utf8")).toBe("built executable");
    expect(readFileSync(join(bundle, "server", "inference.openapi.yaml"), "utf8")).toBe("inference.openapi.yaml");
    expect(existsSync(join(bundle, "web"))).toBe(false);
    expect(existsSync(join(bundle, "server", "private.toml"))).toBe(false);
    expect(existsSync(join(bundle, "server", "scratch-grants.sql"))).toBe(false);
    expect(readFileSync(join(bundle, "deploy", "Caddyfile"), "utf8")).toBe("qualification edge");
    expect(readdirSync(join(bundle, "deploy", "systemd")).sort()).toEqual(systemdFiles);
    for (const file of systemdFiles) {
      expect(readFileSync(join(bundle, "deploy", "systemd", file), "utf8")).toBe(systemdFile(file));
    }
    expect(existsSync(join(bundle, "deploy", "monitoring", "receiver-url"))).toBe(false);
    expect(existsSync(join(bundle, "deploy", "monitoring", "receiver-token"))).toBe(false);
    expect(existsSync(join(bundle, "deploy", "monitoring", "alerts.test.yml"))).toBe(false);
    expect(existsSync(join(bundle, "deploy", "monitoring", "backup-alerts.test.yml"))).toBe(false);
    expect(existsSync(join(bundle, "deploy", "monitoring", "worker-alerts.test.yml"))).toBe(false);
    expect(existsSync(join(bundle, "deploy", "backup", "private.conf"))).toBe(false);
    expect(readFileSync(join(bundle, "server", "vault-grants.sql"), "utf8")).toBe("vault-grants.sql");
    expect(JSON.parse(readFileSync(join(bundle, "release.json"), "utf8"))).toMatchObject({
      revision, dirty: false, server: `server/${program}`, web: null,
    });
  });
});

test("the paired bundle builds fresh web assets, binds all files to one digest, and labels dirty source", () => {
  withFixture(({ root, run, calls, web }) => {
    const { bundle, digest } = buildHosted({ root, run, withWeb: true });
    expect(calls.filter(call => call.cwd === web).map(call => call.args)).toEqual([
      ["install", "--frozen-lockfile"],
      ["run", "build", "--outDir", join(bundle, "web"), "--no-emptyOutDir"],
    ]);
    expect(calls.find(call => call.cwd === web && call.args[0] === "run").nodeEnv).toBe("production");
    expect(JSON.parse(readFileSync(join(bundle, "release.json"), "utf8"))).toMatchObject({
      revision, dirty: true, web: "web",
    });
    expect(existsSync(join(bundle, "web", "stale.html"))).toBe(false);
    expect(existsSync(join(bundle, "web", ".vite"))).toBe(false);
    const sums = readFileSync(join(bundle, "SHA256SUMS"), "utf8");
    const hash = data => createHash("sha256").update(data).digest("hex");
    expect(hash(sums)).toBe(digest);
    const entries = new Map(sums.trimEnd().split("\n").map(line => [line.slice(66), line.slice(0, 64)]));
    expect([...entries.keys()]).toEqual([
      "LICENSE", "deploy/Caddyfile", "deploy/backup/pgbackrest.conf", "deploy/backup/postgresql-archive.conf",
      "deploy/monitoring/alertmanager.yml", "deploy/monitoring/alerts.yml",
      "deploy/monitoring/backup-alerts.yml", "deploy/monitoring/backup-scrapes.yml",
      "deploy/monitoring/blackbox.yml", "deploy/monitoring/prometheus.yml",
      "deploy/monitoring/rolling-worker-scrapes.yml",
      "deploy/monitoring/worker-alerts.yml", "deploy/monitoring/worker-scrapes.yml",
      ...systemdFiles.map(file => `deploy/systemd/${file}`),
      "release.json", "server/backup-monitor-grants.sql", "server/config.example.toml",
      "server/image-operator-grants.sql", "server/inference-grants.sql", "server/inference.openapi.yaml",
      "server/model-monitor-grants.sql", "server/openapi.yaml", "server/owner-recovery-grants.sql",
      "server/payment-grants.sql", "server/qualification-grants.sql", "server/runtime-grants.sql",
      "server/setup-grants.sql", "server/vault-backup-grants.sql", "server/vault-grants.sql",
      `server/${program}`, "web/assets/app.js", "web/assets/inference.openapi-example.yaml",
      "web/fonts/GolosText-variable.ttf", "web/fonts/OFL-GolosText.txt", "web/fonts/README.md", "web/index.html",
    ]);
    for (const [name, expected] of entries) expect(hash(readFileSync(join(bundle, name)))).toBe(expected);
    expect(entries.get("web/assets/inference.openapi-example.yaml")).toBe(entries.get("server/inference.openapi.yaml"));
    writeFileSync(join(bundle, "web", "assets", "app.js"), "a different build");
    expect(hash(readFileSync(join(bundle, "web", "assets", "app.js")))).not.toBe(entries.get("web/assets/app.js"));
  }, { dirty: true });
});

test("systemd supervises site and API independently and gives API turns time to drain", () => {
  const site = systemdFile("relay-hosted-web.service");
  const api = systemdFile("relay-hosted-api@.service");
  const users = systemdFile("relay-hosted-users.conf");
  for (const [role, unit] of [["web", site], ["api", api]]) {
    expect(users).toContain(`m relay-hosted-${role} relay-hosted`);
    expect(unit).toContain(`User=relay-hosted-${role}`);
    expect(unit).toContain(`ZENITH_RELAY_HOSTED_DATABASE_URL_FILE=/etc/relay-hosted/${role}/db-url`);
    expect(unit).toContain("PartOf=relay-hosted.target");
    expect(unit).toContain("WantedBy=relay-hosted.target");
    expect(unit).toContain("Restart=on-failure");
    expect(unit).toContain("RestartSec=5s");
    expect(unit).not.toMatch(/^(Requires|BindsTo|RuntimeMaxSec|WatchdogSec)=/m);
  }
  expect(systemdFile("relay-hosted.target")).toContain("WantedBy=multi-user.target");
  expect(site).toContain("serve --web-dist web");
  expect(site).not.toContain("ZENITH_RELAY_HOSTED_VAULT_");
  expect(api).toContain("serve-text --bind 127.0.0.1:%i");
  expect(api).toContain("KillSignal=SIGTERM");
  const config = readFileSync(new URL("../../hosted/server/config.example.toml", import.meta.url), "utf8");
  const drainSeconds = Number(config.match(/^text_drain_seconds = (\d+)$/m)?.[1]);
  const stopSeconds = Number(api.match(/^TimeoutStopSec=(\d+)s$/m)?.[1]);
  expect(stopSeconds).toBeGreaterThan(drainSeconds);
});

test("the primary backup job is opt-in, separate from Relay and uses the encrypted archive configuration", () => {
  const job = systemdFile("relay-hosted-backup.service");
  const timer = systemdFile("relay-hosted-backup.timer");
  expect(job).toContain("User=postgres");
  expect(job).toContain("UMask=0077");
  expect(job).toContain("7) kind=full;; [1-6]) kind=diff;;");
  expect(timer).toContain("OnCalendar=*-*-* 02:00:00 UTC");
  expect(timer).toContain("Persistent=true");
  expect(timer).toContain("WantedBy=timers.target");
  expect(job + timer).not.toMatch(/relay-hosted\.target|Environment=|accounts\.key/);
  const read = name => readFileSync(new URL(`../../hosted/deploy/backup/${name}`, import.meta.url), "utf8");
  const repo = read("pgbackrest.conf"), archive = read("postgresql-archive.conf");
  for (const unit of [job, archive]) {
    expect(unit).toContain("--config=/etc/relay-hosted/pgbackrest.conf --stanza=relay-hosted");
  }
  for (const setting of ["[relay-hosted]", "repo1-type=s3", "repo1-storage-verify-tls=y",
    "repo1-cipher-type=aes-256-cbc", "repo1-retention-full-type=time", "repo1-retention-full=30",
    "repo1-retention-archive-type=full", "archive-async=n", "archive-check=y"]) {
    expect(repo.split(/\r?\n/)).toContain(setting);
  }
  expect(archive).toContain("archive_timeout = '240s'");
  expect(archive).toContain('archive-push "%p"');
});

test("account backup requires separate mounts for encrypted files and trusted receipts", () => {
  const job = systemdFile("relay-hosted-account-backup.service");
  const timer = systemdFile("relay-hosted-account-backup.timer");
  const mount = "/mnt/relay-account-checkpoints";
  const receipts = "/mnt/relay-account-receipts";
  for (const directive of ["RequiresMountsFor", "AssertPathIsMountPoint", "ReadWritePaths"]) {
    for (const path of [mount, receipts]) {
      expect(job.split(/\r?\n/)).toContain(`${directive}=${path}`);
    }
  }
  expect(job).toContain("User=relay-hosted-snapshot");
  expect(job).toContain("UMask=0077");
  expect(job).toContain("--receipt-dir " + receipts + "/${RELAY_INSTALLATION}");
  expect(job).not.toContain("StateDirectory=");
  expect(job).toContain("ProtectSystem=strict");
  expect(job).toContain("backup-accounts");
  expect(job).toContain("--backup-dir " + mount + "/${RELAY_INSTALLATION}/${INVOCATION_ID}");
  expect(job).toContain("--publish --pgbackrest /usr/bin/pgbackrest --repo-config %d/reader.conf");
  expect(job).toContain("--stanza relay-hosted --repo 1");
  expect(job + timer).not.toMatch(/relay-hosted\.target|--online|accounts\.key|dispatch\.key|server\.pk8|pgbackrest\.conf/);
  expect(timer).toContain("OnCalendar=*-*-* *:00/4:00 UTC");
  expect(timer).toContain("Persistent=true");
  expect(timer).toContain("WantedBy=timers.target");
});

test.skipIf(process.platform !== "linux" || !Bun.which("systemd-analyze") || !Bun.which("systemd-sysusers"))(
  "Linux validates the systemd units and user definitions without installing them", () => {
    withFixture(({ root }) => {
      const dir = join(root, "hosted", "deploy", "systemd");
      const run = (command, args) => {
        const result = spawnSync(command, args, { encoding: "utf8", timeout: 15_000 });
        if (result.error) throw result.error;
        if (result.status !== 0) throw new Error(`${command}: ${result.stderr || result.stdout}`);
      };
      // Use the host's executable for offline unit validation, keeping the actual arguments.
      for (const name of ["relay-hosted-web.service", "relay-hosted-api@.service", "relay-hosted-account-backup.service"]) {
        writeFileSync(join(dir, name), systemdFile(name).replace(/^ExecStart=\S+/m, "ExecStart=/bin/true"));
      }
      const installerFiles = [
        "relay-hosted-edge.service", "relay-hosted-setup.service", "relay-hosted-transfers@.service",
        "relay-hosted-web@.service", "relay-hosted-recover.service", "relay-hosted-recover.timer",
      ];
      const installerFile = name => readFileSync(new URL(`../../hosted/deploy/installer/${name}`, import.meta.url), "utf8");
      for (const name of installerFiles) {
        const unit = installerFile(name)
          .replace(/^(ExecStart(?:Pre)?)=\/opt\/relay-hosted\S+/gm, "$1=/bin/true")
          .replaceAll("@SITE@", "https://relay.example.com").replaceAll("@BIND@", "")
          .replaceAll("@DATA@", "/var/lib/relay-hosted").replaceAll("@ID@", "test-installation");
        writeFileSync(join(dir, name), unit);
      }
      writeFileSync(join(dir, "installer-users.conf"), installerFile("users.conf"));
      const api = join(dir, "relay-hosted-api@.service");
      run("systemd-analyze", ["verify", "--man=no", "--recursive-errors=no",
        join(dir, "relay-hosted.target"), join(dir, "relay-hosted-web.service"),
        join(dir, "relay-hosted-backup.service"), join(dir, "relay-hosted-backup.timer"),
        join(dir, "relay-hosted-account-backup.service"), join(dir, "relay-hosted-account-backup.timer"),
        `${api}:relay-hosted-api@1444.service`, ...installerFiles.map(name => {
          const path = join(dir, name);
          return name.includes("@.") ? `${path}:${name.replace("@.", "@blue.")}` : path;
        }),
      ]);
      run("systemd-sysusers", ["--dry-run", join(dir, "relay-hosted-users.conf"), join(dir, "installer-users.conf")]);
    });
  },
);

test.each([
  [{ webFault: "build" }, "synthetic web build failure"],
  [{ webFault: "extra" }, "Unexpected Hosted web file: fonts/debug.log"],
  [{ webFault: "unexpected-entry" }, "Unexpected Hosted web entry: src/unexpected.tsx"],
  [{ webFault: "preview" }, "Unexpected Hosted web entry: src/preview/PreviewApp.tsx"],
  [{ webFault: "map" }, "Invalid Hosted web asset path"],
  [{ webFault: "missing" }, "Missing Hosted web file: assets/missing.css"],
  [{ changedRevision: true }, "Checkout changed"],
])("a failed build leaves no partial bundle (%j)", (fault, message) => {
  withFixture(({ root, run }) => {
    expect(() => buildHosted({ root, run, withWeb: true })).toThrow(message);
    expect(readdirSync(join(root, ".build", "hosted"))).toEqual([]);
  }, fault);
});
