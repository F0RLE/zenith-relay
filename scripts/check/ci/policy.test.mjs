import { describe, expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { ciSteps, developmentBase } from "./run.mjs";

const releasePush = "github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')";
const root = new URL("../../../", import.meta.url);
const hosted = ciSteps("hosted-integration");
const setup = () => workflow("build.yml").jobs["check-web"].steps.find(step => step.run?.includes("go install github.com/minio/")).run;

function workflow(name) {
  return Bun.YAML.parse(readFileSync(new URL(`.github/workflows/${name}`, root), "utf8"));
}

function needs(job) {
  return Array.isArray(job.needs) ? job.needs : [job.needs];
}

test("Desktop keeps its packaging path without setting a Desktop target for Hosted", () => {
  const config = Bun.TOML.parse(readFileSync(new URL(".cargo/config.toml", root), "utf8"));
  expect(config.build["target-dir"]).toBeUndefined();
  const build = workflow("build.yml");
  expect(build.jobs["check-runtime"].env.CARGO_TARGET_DIR).toBe("desktop/src-tauri/target");
  expect(build.jobs["check-web"].env?.CARGO_TARGET_DIR).toBeUndefined();
  const cases = [
    ["build.yml", "check-runtime", ["desktop/src-tauri"]],
    ["build.yml", "check-windows", ["desktop/src-tauri"]],
    ["build.yml", "build", ["desktop/src-tauri"]],
  ];
  for (const [file, jobName, directories] of cases) {
    const job = workflow(file).jobs[jobName];
    const cache = job.steps.find((step) => step.uses?.startsWith("Swatinem/rust-cache@"));
    const entries = cache?.with?.workspaces?.trim().split(/\r?\n/).map((entry) => entry.trim());
    expect(entries, `${file}: ${jobName}`).toEqual(
      directories.map((directory) => `${directory} -> target`),
    );
    for (const directory of directories) {
      expect(existsSync(new URL(`${directory}/Cargo.toml`, root))).toBe(true);
    }
  }
});

test("Hosted checks compile and test without a Desktop checkout", () => {
  const web = workflow("build.yml").jobs["check-web"];
  for (const job of [web, workflow("hosted-installer.yml").jobs.package]) {
    const paths = job.steps[0].with["sparse-checkout"].trim().split(/\r?\n/);
    for (const path of ["hosted", "shared/frontend", "scripts/build", "scripts/lib", "scripts/check/ci"]) {
      expect(paths).toContain(path);
    }
    expect(paths.some(path => /^(?:\.|desktop)(?:\/|$)/.test(path))).toBe(false);
  }
  expect(web.steps.find(step => step.env?.RELAY_HOSTED_TEST_WEB).run)
    .toContain("test ! -e desktop");
});

test("the CI runner loads in the Hosted sparse checkout without other script directories", () => {
  const dir = mkdtempSync(join(tmpdir(), "relay-ci-sparse-"));
  try {
    // Cone checkout includes files directly in the parents of selected directories.
    for (const parent of ["scripts", "scripts/build", "scripts/lib", "scripts/check", "scripts/check/ci"]) {
      const source = new URL(`${parent}/`, root);
      mkdirSync(join(dir, parent), { recursive: true });
      for (const file of readdirSync(source).filter(name => name.endsWith(".mjs") && !name.endsWith(".test.mjs"))) {
        copyFileSync(new URL(file, source), join(dir, parent, file));
      }
    }
    for (const file of ["package.json", ".bun-version", "rust-toolchain.toml"]) {
      copyFileSync(new URL(file, root), join(dir, file));
    }
    const run = spawnSync(process.execPath, ["run", "ci", "hosted-package", "--plan"], {
      cwd: dir, encoding: "utf8", windowsHide: true,
    });
    expect(run.status, run.stderr).toBe(0);
    expect(run.stdout).toContain("Packaged server dispatch");
    expect(existsSync(join(dir, ".build"))).toBe(false);
  } finally { rmSync(dir, { recursive: true, force: true }); }
});

test("PR verification refuses to silently switch to a different base", () => {
  const pr = { GITHUB_EVENT_NAME: "pull_request", BASE_SHA: "a".repeat(40) };
  expect(developmentBase("HEAD", {})).toBe("HEAD");
  expect(developmentBase(undefined, pr)).toBe(pr.BASE_SHA);
  expect(() => developmentBase("HEAD", pr)).toThrow("base SHA");
  for (const base of ["", "main", undefined]) {
    expect(() => developmentBase(undefined, { ...pr, BASE_SHA: base })).toThrow("base SHA");
  }
});

test("Hosted recovery checks provision a disposable S3 toolchain before running ignored tests", () => {
  const steps = workflow("build.yml").jobs["check-web"].steps;
  const server = steps.find(step => step.env?.RELAY_HOSTED_TEST_WEB);
  const tools = setup();
  expect(steps.findIndex(step => step.run === tools)).toBeLessThan(steps.indexOf(server));
  expect(tools).toMatch(/apt-get install .*pgbackrest/);
  for (const module of ["minio", "mc"]) {
    expect(tools).toMatch(new RegExp(`go install github\\.com/minio/${module}@v0\\.0\\.0-\\d{14}-[a-f0-9]{12}\\b`));
  }
  for (const variable of ["PG_BIN", "CADDY", "PGBACKREST", "MINIO", "MINIO_CLIENT"]) {
    expect(tools).toContain(`export RELAY_TEST_${variable}=`);
    expect(tools.split("for key in ")[1].split(";")[0].split(" ")).toContain(`RELAY_TEST_${variable}`);
  }
  expect(tools).toContain('echo "$key=${!key}" >> "$GITHUB_ENV"');
  expect(server.run).toContain("bun run ci hosted-integration");
  expect(server["continue-on-error"]).toBeUndefined();
});

test("Hosted capacity and shared-worker scenarios still run as required checks", () => {
  const socket = "edge_proxy_cases::websocket_load::hosted_websocket_capacity_1000_with_caddy";
  const workers = [
    "workspace_dispatch_cases::two_text_workers_share_workspace_limits_and_idempotency",
    "workspace_dispatch_cases::two_text_workers_serve_small_workspaces_under_continuous_shared_supply_load",
  ];
  const [inventory, shared, ordinary, load] = hosted.slice(-4);
  expect(inventory.requiredTests).toEqual(expect.arrayContaining([socket, ...workers,
    "server_dispatch_cases::edge::edge_installer_routes_a_server_domain_to_the_standalone_worker"]));
  for (const step of [inventory, shared, ordinary, load]) expect(step.args).toContain("caddy-tests");
  const filters = step => step.args.slice(step.args.indexOf("--") + 1);
  expect(filters(shared)).toEqual(["--ignored", "--exact", "--test-threads=1", "--show-output", ...workers]);
  expect(filters(ordinary)).toEqual(["--include-ignored", "--test-threads=2", ...[socket, ...workers].flatMap(name => ["--skip", name])]);
  expect(ordinary.args).toContain("--no-fail-fast");
  expect(filters(load)).toEqual(["--ignored", "--exact", "--test-threads=1", socket]);
});

test("Hosted dispatch exercises the server binary separately from the localhost control", () => {
  for (const [index, name, target] of [
    [0, "local_accounts_import_and_sign_in_use_the_real_hosted_workspace", "owner_passkeys"],
    [2, "server_dispatch_cases::opt_in_localhost_control_sends_once_through_the_account_not_the_api", "request_selection"],
    [6, "auth::local_accounts::pool::supply::publication_test::server_owner_publishes_and_renews_without_the_api_vault_or_local_tools", "--lib"],
  ]) {
    expect(hosted[index].requiredTests).toEqual([name]);
    expect(hosted[index].args.slice(0, -1)).toEqual(hosted[index + 1].args.slice(0, -3));
    expect(hosted[index + 1].args).toContain(target);
    expect(hosted[index + 1].args.includes("local-account-workspace")).toBe(index !== 6);
    expect(hosted[index + 1].args.slice(-4)).toEqual(["--ignored", "--exact", "--test-threads=1", name]);
  }
  for (const [inventory, tests, expected] of [
    [...hosted.slice(4, 6), "server_dispatch_cases::default_build_refuses_even_a_ready_local_account_without_buying_api"],
    [...ciSteps("hosted-package"), "server_dispatch_cases::edge::edge_installer_routes_a_server_domain_to_the_standalone_worker"],
  ]) {
    expect(inventory.requiredTests).toContain(expected);
    expect(inventory.requiredTests).toContain("server_dispatch_cases::server_account::installed_account_link_rotates_after_restart_and_never_buys_during_a_wait");
    expect(inventory.args.slice(0, -1)).toEqual(tests.args.slice(0, -2));
    expect(tests.args.includes("caddy-tests")).toBe(expected.includes("::edge::"));
    expect(tests.args).not.toContain("local-account-workspace");
    expect(tests.args).toContain("request_selection");
    expect(tests.args.slice(-3)).toEqual(["--ignored", "--test-threads=1", "server_dispatch_cases::"]);
  }
  const packaged = workflow("hosted-installer.yml").jobs.package.steps.find(step =>
    step.run?.includes('export RELAY_HOSTED_TEST_BUNDLE="$HOSTED_BUNDLE"'));
  expect(packaged.run).toContain("bun run ci hosted-package");
  expect(packaged.run).toContain("sha256sum --strict --quiet -c SHA256SUMS");
  expect(packaged["continue-on-error"]).toBeUndefined();
});

test("Hosted HTTPS checks verify the documented Caddy archive before running it", () => {
  const readme = readFileSync(new URL("hosted/server/README.md", root), "utf8");
  const version = /with Caddy (\d+\.\d+\.\d+) and a disposable/.exec(readme)?.[1];
  expect(version).toBeDefined();
  expect(setup()).toContain(`/releases/download/v${version}/caddy_${version}_linux_amd64.tar.gz`);
  expect(setup()).toMatch(/[a-f0-9]{64} \| sha256sum --check\n\s+tar -xzf caddy\.tar\.gz caddy/);
});

test("Hosted CI builds both installer formats without publishing", () => {
  const hosted = workflow("hosted-installer.yml");
  expect(hosted.permissions).toEqual({ contents: "read" });
  expect(Object.keys(hosted.on)).toContain("workflow_call");
  expect(hosted.on.pull_request).toBeUndefined();
  for (const path of ["hosted/**", "shared/frontend/**", ".bun-version", "rust-toolchain.toml"]) {
    expect(hosted.on.push.paths).toContain(path);
  }
  expect(hosted.on.push.tags).toEqual(["v*"]);
  const job = hosted.jobs.package;
  expect(job.strategy.matrix.include.map(({ arch }) => arch)).toEqual(["amd64", "arm64"]);
  const steps = job.steps;
  const uploads = steps.filter(step => step.uses?.startsWith("actions/upload-artifact@"));
  expect(uploads.map(step => step.with.name)).toEqual([
    "relay-hosted-ubuntu-24.04-amd64", "relay-hosted-compose-linux-${{ matrix.arch }}",
  ]);
  for (const [index, format] of [[0, "installer"], [1, "compose"]]) {
    const smoke = steps.find(step => step.run?.includes(`hosted/deploy/${format}/smoke.sh`));
    expect(smoke, format).toBeDefined();
    expect(steps.indexOf(smoke)).toBeLessThan(steps.indexOf(uploads[index]));
    expect(smoke.if).toBe(uploads[index].if);
    expect(smoke["continue-on-error"]).toBeUndefined();
  }
  expect(steps.some(step => step.run?.includes("docker push") || step.run?.includes("gh release"))).toBe(false);
});

test("the PR gate runs Hosted packaging only on a successful, applicable plan", () => {
  const build = workflow("build.yml");
  const plan = build.jobs["plan-hosted-packages"];
  expect(plan.if).toBe("github.event_name == 'pull_request'");
  expect(plan.steps[0].with["fetch-depth"]).toBe(2);
  expect(plan.steps[0].with["persist-credentials"]).toBe(false);
  expect(plan.steps.at(-1).env.BASE_SHA).toBe("${{ github.event.pull_request.base.sha }}");
  expect(plan.outputs.required).toBe("${{ steps.paths.outputs.required }}");
  expect(build.jobs["check-hosted-packages"]).toEqual({
    name: "Package Hosted",
    needs: "plan-hosted-packages",
    if: "needs.plan-hosted-packages.outputs.required == 'true'",
    uses: "./.github/workflows/hosted-installer.yml",
  });
});

describe("desktop CI", () => {
  const build = workflow("build.yml");

  test("release publication compiles separate changelogs and stops on assembly errors", () => {
    const steps = build.jobs["publish-release"].steps;
    const setup = steps.findIndex((step) => step.uses?.startsWith("oven-sh/setup-bun@"));
    const prepare = steps.findIndex((step) => step.name === "Prepare release body");
    expect(setup).toBeGreaterThan(-1);
    expect(prepare).toBeGreaterThan(setup);
    expect(steps[prepare].run).toContain("bun scripts/release/build-release-notes.mjs $env:GITHUB_REF_NAME");
    expect(steps[prepare].run).toContain("if ($LASTEXITCODE -ne 0)");
    expect(steps[prepare]["continue-on-error"]).toBeUndefined();
  });

  test("only confirmed duplicate release pushes may omit the independent check suite", () => {
    const plan = build.jobs["check-plan"];
    expect(plan.if).toBe("github.event_name == 'push' && startsWith(github.ref, 'refs/heads/release/')");
    expect(plan.permissions).toEqual({ contents: "read", actions: "read", "pull-requests": "read" });
    expect(plan.outputs["run-checks"]).toBe("${{ steps.plan.outputs.run-checks }}");
    expect(plan.steps.at(-1).run).toBe('bun scripts/check/ci/plan.mjs >> "$GITHUB_OUTPUT"');
    expect(plan.steps.at(-1)["continue-on-error"]).toBeUndefined();
    for (const name of ["check-dev", "check-format", "check-audit", "check-runtime", "check-windows", "check-desktop", "check-web", "check-hosted-ui"]) {
      expect(needs(build.jobs[name])).toEqual(["check-plan"]);
      expect(build.jobs[name].if).toBe("${{ !cancelled() && (needs.check-plan.result == 'skipped' || needs.check-plan.result == 'success') && needs.check-plan.outputs.run-checks != 'false' }}");
      expect(build.jobs[name]["continue-on-error"]).toBeUndefined();
    }
  });

  test("documentation checks use locked dependencies and cannot be skipped silently", () => {
    const steps = build.jobs["check-dev"].steps;
    const install = steps.findIndex((step) => step.run === "bun install --frozen-lockfile"
      && step["working-directory"] === "desktop/frontend");
    const scripts = steps.findIndex((step) => step.run === "bun run ci dev");
    const pkg = JSON.parse(readFileSync(new URL("package.json", root)));
    expect(pkg.scripts["test:scripts"]).toBe("bun test ./scripts");
    expect(pkg.scripts["check:docs"]).toBe("bun scripts/check/check-docs.mjs");
    expect(steps[scripts].env.BASE_SHA).toBe("${{ github.event.pull_request.base.sha }}");
    expect(ciSteps("dev", "HEAD").map(step => step.args)).toEqual([
      ["run", "test:scripts"], ["run", "check:docs"],
      ["scripts/check/check-agent-guardrails.mjs", "HEAD"], ["scripts/check/check-duplicate-code.mjs", "HEAD"],
    ]);
    expect(build.jobs["check-windows"].steps.some(step => step.run === "./scripts/maintenance/rust-cache.test.ps1")).toBe(true);
    expect(install).toBeGreaterThan(-1);
    expect(scripts).toBeGreaterThan(install);
    expect(steps[scripts].if).toBeUndefined();
    expect(steps[scripts]["continue-on-error"]).toBeUndefined();
  });

  test("retired server manifests and deployment are not part of supported builds", () => {
    for (const path of ["relay-server/Cargo.toml", ".github/workflows/relay-server.yml"]) {
      expect(existsSync(new URL(path, root))).toBe(false);
    }
    expect(JSON.stringify(build)).not.toContain("relay-server/");
    const dependabot = Bun.YAML.parse(readFileSync(new URL(".github/dependabot.yml", root), "utf8"));
    expect(dependabot.updates.filter((update) => update["package-ecosystem"] === "cargo")
      .map((update) => update.directory).sort()).toEqual(["/crates/relay-core", "/desktop/src-tauri", "/hosted/server", "/hosted/worker"]);
  });

  test("an older pull request run is cancelled, but a tag or manual run is not", () => {
    expect(build.concurrency["cancel-in-progress"]).toBe("${{ github.event_name == 'pull_request' }}");
  });

  test("pull requests and main run checks, including the Windows Rust tests", () => {
    expect(build.jobs["check-windows"]["runs-on"]).toBe("windows-latest");
    const steps = build.jobs["check-windows"].steps;
    const run = steps.find(step => step.run === "bun run ci windows");
    expect(run).toBeDefined();
    expect(run.if).toBeUndefined();
    expect(run["continue-on-error"]).toBeUndefined();
    const windows = ciSteps("windows");
    expect(windows[0].args).toEqual(["run", "check:desktop"]);
    expect(windows[1].args.slice(1)).toEqual(["test", "--manifest-path", "desktop/src-tauri/Cargo.toml", "--locked", "--no-run", "--timings"]);
    expect(windows[2].args.join(" ")).toContain("test --manifest-path desktop/src-tauri/Cargo.toml --locked -- --test-threads=1");
    expect(windows.at(-1).args).toEqual(expect.arrayContaining(["--lib", "zenith-relay-windows-power", "zenith-relay-windows-launch"]));
    for (const group of ["windows", "desktop"]) {
      const native = ciSteps(group);
      const credential = "key_storage::native::tests::synthetic_secret_survives_entry_recreation";
      expect(native.slice(-3, -1)).toEqual(ciSteps("desktop-keyring"));
      expect(native.at(-3).requiredTests).toEqual([credential]);
      expect(native.at(-2).args.slice(-4)).toEqual(["--ignored", "--exact", "--test-threads=1", credential]);
    }
    expect(build.jobs.build.needs).toBeUndefined();
    expect(needs(build.jobs["publish-release"])).toEqual(["check", "check-windows", "check-web", "build"]);
  });

  test("Linux installers also require discovery before exercising the native credential store", () => {
    const steps = build.jobs.build.steps;
    const check = steps.findIndex(step => step.run?.includes("bun run ci desktop-keyring"));
    expect(check).toBeGreaterThan(-1);
    expect(steps[check].if).toBe("runner.os == 'Linux'");
    expect(steps[check].run).toContain("dbus-run-session");
    expect(steps[check]["continue-on-error"]).toBeUndefined();
    expect(check).toBeLessThan(steps.findIndex(step => step.uses?.startsWith("tauri-apps/tauri-action@")));
  });

  test("Hosted server and web build checks run independently and gate publication", () => {
    const web = build.jobs["check-web"];
    expect(web).toBeDefined();
    expect(web.defaults.run["working-directory"]).toBe("hosted/web");
    expect(web["continue-on-error"]).toBeUndefined();
    for (const command of [
      "bun install --frozen-lockfile",
      "bun run ci hosted-ui",
      "bun run ci worker",
    ]) {
      const step = web.steps.find((step) => step.run === command);
      expect(step, command).toBeDefined();
      expect(step.if).toBeUndefined();
      expect(step["continue-on-error"]).toBeUndefined();
    }
    expect(web.steps.some((step) => step.run?.startsWith("bunx --no-install playwright install")
      && step.run.includes("chromium"))).toBe(true);
    expect(needs(build.jobs["publish-release"])).toContain("check-web");
    const bootstrap = web.steps.find(step => step.env?.RELAY_HOSTED_TEST_WEB);
    expect(bootstrap?.env.RELAY_HOSTED_TEST_WEB).toBe("1");
    expect(bootstrap?.run).toContain("bun run ci hosted-integration");
    expect(ciSteps("hosted-ui").map(s => s.args)).toEqual([["run", "test"], ["run", "build"]]);
    expect(ciSteps("worker").map(s => s.args[1])).toEqual(["check:worker", "clippy", "test"]);
  });

  test("formatting blocks Check without preventing the native or integration tests from starting", () => {
    const format = build.jobs["check-format"];
    expect(format.steps.at(-1).run).toBe("bun run ci format");
    expect(format.steps.at(-1).if).toBeUndefined();
    expect(format.steps.at(-1)["continue-on-error"]).toBeUndefined();
    expect(needs(build.jobs.check)).toContain("check-format");
    const steps = ciSteps("format");
    for (const path of ["crates/relay-core", "desktop/src-tauri", "hosted/server", "hosted/worker"]) {
      expect(steps.map(s => s.args.slice(1))).toContainEqual(["fmt", "--manifest-path", `${path}/Cargo.toml`, "--all", "--", "--check"]);
    }
    for (const name of ["check-runtime", "check-web", "check-windows"]) expect(needs(build.jobs[name])).not.toContain("check-format");
  });

  test("compiler diagnostics precede the native suites and Hosted verifies the opt-in workspace", () => {
    const runtime = build.jobs["check-runtime"].steps;
    const desktop = runtime.findIndex(step => step.run?.includes("bun run ci desktop\n"));
    const core = runtime.findIndex(step => step.run === "bun run ci core");
    expect(core).toBeGreaterThan(-1);
    expect(core).toBeLessThan(desktop);
    for (const group of ["desktop", "core"]) {
      expect(ciSteps(group).slice(0, 3).map(s => s.args[1])).toEqual([`check:${group}`, "clippy", "test"]);
    }
    const hosted = build.jobs["check-web"].steps;
    const hostedCheck = hosted.findIndex(step => step.run === "bun run ci hosted");
    const checks = ciSteps("hosted");
    expect(checks.slice(0, 3).map(s => s.args[1])).toEqual(["check:hosted", "check:hosted:caddy", "check:hosted:local"]);
    expect(checks[3].args.slice(-3)).toEqual(["--features", "local-account-workspace", "--lib"]);
    expect(checks.find(s => s.args[1] === "clippy").args).toContain("caddy-tests");
    expect(checks.at(-1).args.slice(-4)).toEqual(["-p", "zenith-relay-hosted-device", "-p", "zenith-relay-vault-envelope"]);
    const integration = hosted.findIndex(step => step.env?.RELAY_HOSTED_TEST_WEB);
    expect(hostedCheck).toBeGreaterThan(-1);
    expect(hostedCheck).toBeLessThan(integration);
    expect(JSON.stringify(workflow("hosted-installer.yml"))).not.toContain("local-account-workspace");
  });

  test("Desktop browser shards run independently without cancelling the remaining coverage", () => {
    const ui = build.jobs["check-ui"];
    const producer = build.jobs["check-desktop"];
    expect(needs(ui)).toEqual(["check-desktop"]);
    expect(ui.if).toContain("needs.check-desktop.result == 'success'");
    const upload = producer.steps.find(step => step.uses?.startsWith("actions/upload-artifact@"));
    const download = ui.steps.find(step => step.uses?.startsWith("actions/download-artifact@"));
    expect(upload.with["if-no-files-found"]).toBe("error");
    expect(upload.with.path).toBe("desktop/frontend/dist/");
    expect(download.with).toEqual({ name: upload.with.name, path: upload.with.path });
    expect(producer.steps.at(-2).run).toBe("bun run ci desktop-ui");
    expect(ciSteps("desktop-ui").map(s => s.args)).toEqual([["run", "test:unit"], ["run", "build"]]);
    for (const job of ["publish-release", "publish-updater-manifest"]) {
      const assets = build.jobs[job].steps.find(step => step.uses?.startsWith("actions/download-artifact@"));
      expect(assets.with.pattern).toBe("zenith-relay-*");
      expect(upload.with.name).not.toStartWith("zenith-relay-");
    }
    expect(ui["continue-on-error"]).toBeUndefined();
    expect(ui.strategy["fail-fast"]).toBe(false);
    expect(ui.strategy.matrix.shard).toEqual([1, 2, 3, 4]);
    expect(ui.defaults.run["working-directory"]).toBe("desktop/frontend");
    const run = ui.steps.find((step) => step.name === "Run browser tests");
    expect(ui.steps.indexOf(download)).toBeLessThan(ui.steps.indexOf(run));
    expect(run.run).toBe('bun run test:e2e --shard="$SHARD/$SHARDS"');
    expect(run.env).toEqual({
      RELAY_VERIFY_BUILT_DESKTOP: "1", SHARD: "${{ matrix.shard }}", SHARDS: "${{ strategy.job-total }}",
    });
    expect(run.if).toBeUndefined();
    expect(run["continue-on-error"]).toBeUndefined();
    expect(build.jobs["check-runtime"].steps.some((step) => step.run === "bun run test:e2e")).toBe(false);
  });

  test("Hosted browser shards are required independently of the server checks", () => {
    const ui = build.jobs["check-hosted-ui"];
    const server = build.jobs["check-web"];
    expect(needs(ui)).toEqual(["check-plan"]);
    expect(needs(server)).toEqual(["check-plan"]);
    expect(ui.if).toBe(server.if);
    expect(ui["continue-on-error"]).toBeUndefined();
    expect(ui.strategy["fail-fast"]).toBe(false);
    expect(ui.strategy.matrix.shard).toEqual([1, 2, 3, 4]);
    expect(ui.defaults.run["working-directory"]).toBe("hosted/web");
    expect(ui.steps.some((step) => step.run === "bun install --frozen-lockfile")).toBe(true);
    expect(ui.steps.some((step) => step.run?.startsWith("bunx --no-install playwright install")
      && step.run.includes("chromium"))).toBe(true);
    const run = ui.steps.find((step) => step.name === "Run Hosted browser tests");
    expect(run.run).toBe('bun run test:e2e --shard="$SHARD/$SHARDS"');
    expect(run.env).toEqual({
      SHARD: "${{ matrix.shard }}",
      SHARDS: "${{ strategy.job-total }}",
    });
    expect(run.if).toBeUndefined();
    expect(run["continue-on-error"]).toBeUndefined();
    expect(server.steps.some((step) => step.run?.includes("bun run test:e2e"))).toBe(false);
  });

  test("the existing Check status fails closed on failed, skipped or cancelled dependencies", () => {
    const gate = build.jobs.check;
    expect(gate.name).toBe("Check");
    expect(needs(gate)).toEqual(expect.arrayContaining([
      "check-plan", "check-dev", "check-format", "check-audit", "check-runtime", "check-desktop", "check-ui", "check-windows",
      "check-web", "check-hosted-ui", "plan-hosted-packages", "check-hosted-packages",
    ]));
    for (const job of Object.keys(build.jobs).filter(name => name.startsWith("check-"))) expect(needs(gate)).toContain(job);
    expect(gate.if).toBe("always() && !(needs.check-plan.result == 'success' && needs.check-plan.outputs.run-checks == 'false')");
    expect(gate["continue-on-error"]).toBeUndefined();
    expect(gate.steps).toHaveLength(1);
    const step = gate.steps[0];
    expect(step.shell).toBe("node {0}");
    expect(step.env).toEqual({ RESULTS: "${{ toJSON(needs) }}" });
    expect(step.if).toBeUndefined();
    expect(step["continue-on-error"]).toBeUndefined();
    const check = (override = {}, decision = "true", event = "pull_request", ref = "refs/heads/main") => {
      const jobs = Object.fromEntries(needs(gate).map(key => [key, { result: "success", outputs: {} }]));
      jobs["check-plan"].result = ref.startsWith("refs/heads/release/") ? "success" : "skipped";
      if (event !== "pull_request") jobs["plan-hosted-packages"].result = "skipped";
      else jobs["plan-hosted-packages"].outputs.required = decision;
      if (event !== "pull_request" || decision === "false") jobs["check-hosted-packages"].result = "skipped";
      for (const [key, result] of Object.entries(override)) jobs[key] = { ...jobs[key], result };
      return spawnSync(process.execPath, ["-e", step.run], { windowsHide: true,
        env: { GITHUB_EVENT_NAME: event, GITHUB_REF: ref, RESULTS: JSON.stringify(jobs) },
      }).status;
    };
    expect(check()).toBe(0);
    expect(check({}, "false")).toBe(0);
    expect(check({}, "", "push")).toBe(0);
    expect(check({}, "", "push", "refs/heads/release/example")).toBe(0);
    expect(check({}, "", "workflow_dispatch", "refs/tags/v1")).toBe(0);
    expect(check({}, "")).toBe(1);
    expect(check({ "check-hosted-packages": "success" }, "false")).toBe(1);
    expect(check({ "check-plan": "failure" }, "", "push", "refs/heads/release/example")).toBe(1);
    for (const name of needs(gate).filter(name => name !== "check-plan")) {
      expect(check({ [name]: "skipped" }), name).toBe(1);
    }
    expect(check({ "additional-check": "failure" })).toBe(1);
    expect(check({ "check-audit": "cancelled" })).toBe(1);
  }, 15_000);

  test("installers are built only for a manual run or a pushed version tag", () => {
    expect(build.jobs.build.if).toBe(
      "github.event_name == 'workflow_dispatch' || (github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v'))",
    );
  });

  test("main and release branches receive checks without broadening publication", () => {
    expect(build.on.push.branches).toEqual(["main", "release/**"]);
    expect(build.on.pull_request.branches).toEqual(["main", "release/**"]);
    expect(build.jobs["publish-release"].if).toContain(releasePush);
  });

  test("every third-party action is pinned to a full commit", () => {
    for (const name of new Bun.Glob("*.yml").scanSync({ cwd: fileURLToPath(new URL(".github/workflows/", root)) })) {
      for (const job of Object.values(workflow(name).jobs)) {
        for (const step of job.steps ?? []) {
          if (step.uses && !step.uses.startsWith("./")) expect(step.uses).toMatch(/^[\w.-]+\/[\w./-]+@[a-f0-9]{40}$/);
        }
      }
    }
  });

  test("audits are required without making tests depend on advisory results", () => {
    const audit = build.jobs["check-audit"];
    expect(audit.strategy["fail-fast"]).toBe(false);
    expect(audit.strategy.matrix.include.map(entry => entry.directory)).toEqual([undefined, "desktop/frontend", "hosted/web"]);
    const prepare = audit.steps.findIndex(step => step.name === "Prepare RustSec advisory database");
    const rust = audit.steps.findIndex(step => step.name === "Audit Cargo lockfiles");
    expect(rust).toBeGreaterThan(prepare);
    expect(audit.steps[prepare].run).toContain("fetch --depth=1 origin refs/heads/main");
    expect(audit.steps[prepare].run).toContain("RustSec snapshot: %H (%cI)");
    expect(audit.steps[rust].run).toContain("for directory in crates/relay-core desktop/src-tauri hosted/server hosted/worker;");
    expect(audit.steps[rust].run).toContain('cargo fetch --locked --manifest-path "$directory/Cargo.toml" &&');
    expect(audit.steps[rust].run).toContain('cargo audit --db "$RUSTSEC_ADVISORY_DB" --no-fetch --file "$directory/Cargo.lock" || status=1');
    expect(audit.steps[rust].run).toContain('exit "$status"');
    expect(audit.steps.find(step => step.name === "Audit locked Bun dependencies").run)
      .toContain("bun install --frozen-lockfile\nbun audit");
    expect(audit.steps.every(step => step["continue-on-error"] === undefined)).toBe(true);
    for (const name of ["check-runtime", "check-web"]) {
      expect(needs(build.jobs[name])).not.toContain("check-audit");
      expect(build.jobs[name].steps.some(step => /\b(?:bun|cargo) audit\b/.test(step.run ?? ""))).toBe(false);
    }
  });

  test("CI reads the repository toolchain pins", () => {
    const bunVersion = readFileSync(new URL(".bun-version", root), "utf8").trim();
    const pkg = JSON.parse(readFileSync(new URL("package.json", root), "utf8"));
    expect(pkg.engines.bun).toBe(bunVersion);
    for (const file of ["build.yml", "hosted-installer.yml"]) {
      for (const step of Object.values(workflow(file).jobs).flatMap(job => job.steps ?? [])) {
        if (step.uses?.startsWith("oven-sh/setup-bun@")) {
          expect(step.with).toEqual({ "bun-version-file": ".bun-version" });
        }
        expect(step.uses?.startsWith("dtolnay/rust-toolchain@") ?? false).toBe(false);
        if (step.name === "Install pinned Rust toolchain") {
          expect(step.run).toBe("rustup toolchain install --no-self-update");
        }
      }
    }
    const metadata = workflow("pr-metadata.yml").jobs.metadata.steps.find(step => step.uses?.startsWith("oven-sh/setup-bun@"));
    expect(metadata.with["bun-version-file"]).toBe("${{ hashFiles('.bun-version') != '' && '.bun-version' || '' }}");
    expect(metadata.with["bun-version"]).toBe(`\${{ hashFiles('.bun-version') == '' && '${bunVersion}' || '' }}`);
    expect(JSON.stringify(build)).not.toContain("ubuntu-latest");
  });

  test("Dependabot maintains the actual Bun lockfiles for Desktop and web", () => {
    const config = Bun.YAML.parse(readFileSync(new URL(".github/dependabot.yml", root), "utf8"));
    expect(config.updates.filter((entry) => entry["package-ecosystem"] === "bun").map((entry) => entry.directory).sort()).toEqual(["/desktop/frontend", "/hosted/web"]);
    expect(config.updates.some((entry) => entry["package-ecosystem"] === "npm")).toBe(false);
    for (const directory of ["desktop/frontend", "hosted/web"]) expect(existsSync(new URL(`${directory}/bun.lock`, root))).toBe(true);
  });

  test("Linux checks use the canonical archive for direct and mirror-list APT sources", () => {
    for (const jobName of ["check-runtime", "check-ui", "check-web", "check-hosted-ui"]) {
      const steps = build.jobs[jobName].steps;
      const mirrorIndex = steps.findIndex((step) => step.run?.includes("sudo sed -i -E"));
      expect(mirrorIndex, jobName).toBeGreaterThan(-1);
      const script = steps[mirrorIndex].run;
      expect(script).toContain("/etc/apt/sources.list.d/ubuntu.sources");
      const replacements = [...script.matchAll(/s\|([^|]+)\|([^|]+)\|g/g)];
      expect(replacements).toHaveLength(2);
      for (const source of [
        "http://azure.archive.ubuntu.com/ubuntu/",
        "https://azure.archive.ubuntu.com/ubuntu/",
        "mirror+file:/etc/apt/apt-mirrors.txt",
      ]) {
        const rewritten = replacements.reduce((value, [, pattern, replacement]) =>
          value.replace(new RegExp(pattern, "g"), replacement), `URIs: ${source}`);
        expect(rewritten).toBe("URIs: https://archive.ubuntu.com/ubuntu/");
      }
      expect(steps[mirrorIndex]["continue-on-error"]).toBeUndefined();
      if (jobName !== "check-runtime") {
        const browser = steps.findIndex((step) => step.run?.startsWith("bunx --no-install playwright install"));
        expect(browser).toBeGreaterThan(mirrorIndex);
        expect(steps[browser]["timeout-minutes"]).toBe(10);
      }
    }
  });

  test("pool admission contention runs alongside the ordinary core suite", () => {
    const steps = build.jobs["check-runtime"].steps;
    const core = steps.find(step => step.run === "bun run ci core");
    expect(core.if).toBeUndefined();
    expect(core["continue-on-error"]).toBeUndefined();
    const [ordinary, discover, load] = ciSteps("core").slice(-3);
    const name = "runtime::admission::tests::load::large_mixed_queue_reaches_per_principal_limit_without_starvation";
    expect(ordinary.args.slice(1)).toEqual(["test", "--manifest-path", "crates/relay-core/Cargo.toml", "--locked"]);
    expect(discover.requiredTests).toEqual([name]);
    expect(load.args.slice(-4)).toEqual(["--ignored", "--exact", "--test-threads=1", name]);
  });

  test("a manual run cannot publish, even from a tag", () => {
    expect(build.jobs["publish-release"].if).toContain(releasePush);
    expect(build.jobs["publish-updater-manifest"].if).toContain(`${releasePush} && !contains(github.ref_name, '-')`);
    expect(build.jobs["publish-release"].if).not.toContain("workflow_dispatch");
  });

  test("publication tolerates a skipped planning ancestor but requires successful dependencies", () => {
    expect(build.jobs["publish-release"].if).toBe([
      "!cancelled()",
      releasePush,
      "needs.check.result == 'success'",
      "needs.check-windows.result == 'success'",
      "needs.check-web.result == 'success'",
      "needs.build.result == 'success'",
    ].join(" && "));
    expect(build.jobs["publish-updater-manifest"].if).toBe([
      "!cancelled()",
      releasePush,
      "!contains(github.ref_name, '-')",
      "needs.publish-release.result == 'success'",
    ].join(" && "));
    for (const name of ["publish-release", "publish-updater-manifest"]) {
      expect(build.jobs[name]["continue-on-error"]).toBeUndefined();
    }
  });

  test("a release stays draft until installers and updater uploads succeed", () => {
    const release = build.jobs["publish-release"].steps.find((step) => step.name === "Publish release assets");
    expect(release.run).toContain("'--verify-tag', '--draft'");
    const assets = build.jobs["publish-release"].steps.find((step) => step.name === "Check all release assets before publishing");
    expect(assets.run.indexOf("Copy-Item -LiteralPath LICENSE")).toBeLessThan(assets.run.indexOf("$hashes ="));
    const upload = build.jobs["publish-updater-manifest"].steps.find((step) => step.name === "Upload updater assets");
    expect(upload.run).toContain('if ($LASTEXITCODE -ne 0) { throw');
    const final = build.jobs["finalize-release"];
    expect(needs(final)).toEqual(["publish-release", "publish-updater-manifest"]);
    expect(final.if).toContain(releasePush);
    expect(final.if).toContain("!cancelled()");
    expect(final.if).toContain("needs.publish-release.result == 'success'");
    expect(final.if).toContain("needs.publish-updater-manifest.result == 'success'");
    expect(final.if).toContain("contains(github.ref_name, '-') && needs.publish-updater-manifest.result == 'skipped'");
    expect(final.if).not.toContain("workflow_dispatch");
    expect(final.steps[0].run).toContain("--draft=false");
    expect(final.steps[0].env.GH_REPO).toBe("${{ github.repository }}");
  });
});

describe("agent guardrails", () => {
  test("checks added code in staged and unstaged directory moves without flagging unchanged history", () => {
    const root = mkdtempSync(join(tmpdir(), "zenith-guardrails-move-"));
    const script = fileURLToPath(new URL("../check-agent-guardrails.mjs", import.meta.url));
    const env = { ...process.env };
    delete env.GITHUB_BASE_REF;
    const git = (args) => {
      const result = spawnSync("git", args, { cwd: root, env, encoding: "utf8", windowsHide: true });
      expect(result.status, result.stderr).toBe(0);
      return result.stdout;
    };
    const run = () => spawnSync(process.execPath, [script, "HEAD"], { cwd: root, env, encoding: "utf8", windowsHide: true });
    try {
      git(["init", "--quiet"]);
      git(["config", "user.name", "Synthetic fixture"]);
      git(["config", "user.email", "fixture@example.test"]);
      git(["config", "commit.gpgsign", "false"]);
      mkdirSync(join(root, "src-tauri"));
      const original = '// Unchanged source preserved by a directory move.\n'.repeat(20)
        + 'fn existing() { panic!("unchanged baseline"); }\n';
      writeFileSync(join(root, "src-tauri/source.rs"), original);
      git(["add", "src-tauri"]);
      git(["commit", "--quiet", "-m", "synthetic baseline"]);
      mkdirSync(join(root, "desktop"));
      renameSync(join(root, "src-tauri"), join(root, "desktop/src-tauri"));
      const before = git(["ls-files", "--stage"]);
      const moved = run();
      expect(moved.status, moved.stderr).toBe(0);
      expect(git(["ls-files", "--stage"])).toBe(before);
      writeFileSync(join(root, "desktop/src-tauri/source.rs"), original + 'fn added() { panic!("new violation"); }\n');
      const changed = run();
      expect(changed.status, changed.stderr).toBe(1);
      expect(changed.stderr).toContain("new violation");
      expect(changed.stderr).not.toContain("unchanged baseline");
      expect(git(["ls-files", "--stage"])).toBe(before);
      git(["add", "--all"]);
      const stagedIndex = git(["ls-files", "--stage"]);
      const staged = run();
      expect(staged.status, staged.stderr).toBe(1);
      expect(staged.stderr).toContain("new violation");
      expect(staged.stderr).not.toContain("unchanged baseline");
      expect(git(["ls-files", "--stage"])).toBe(stagedIndex);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  }, 30_000);

  test("checks large patches and untracked sources without changing the index", () => {
    const root = mkdtempSync(join(tmpdir(), "zenith-guardrails-test-"));
    const script = fileURLToPath(new URL("../check-agent-guardrails.mjs", import.meta.url));
    const env = { ...process.env };
    delete env.GITHUB_BASE_REF;
    try {
      for (const args of [
        ["init", "--quiet"],
        ["config", "user.name", "Synthetic fixture"],
        ["config", "user.email", "fixture@example.test"],
        ["config", "commit.gpgsign", "false"],
        ["commit", "--allow-empty", "--quiet", "-m", "fixture base"],
      ]) {
        const result = spawnSync("git", args, { cwd: root, encoding: "utf8", env, windowsHide: true });
        expect(result.status, result.stderr).toBe(0);
      }
      mkdirSync(join(root, "crates"));
      mkdirSync(join(root, "crates/tests"));
      const source = join(root, "crates/source.rs");
      const patch = "// Synthetic padding exercises the complete release diff.\n".repeat(25_000);
      expect(Buffer.byteLength(patch)).toBeGreaterThan(1_048_576);
      writeFileSync(source, patch);
      writeFileSync(join(root, "crates/tests/fixture.rs"), 'fn fixture() { panic!("synthetic"); }\n');
      writeFileSync(join(root, "crates/.gitignore"), "ignored.rs\n");
      writeFileSync(join(root, "crates/ignored.rs"), 'fn ignored() { panic!("synthetic"); }\n');
      for (const area of ["server", "worker"]) {
        const src = join(root, "hosted", area, "src");
        mkdirSync(src, { recursive: true });
        writeFileSync(join(src, "main.rs"), 'fn main() { println!("usage"); eprintln!("warning"); }\n');
        writeFileSync(join(src, "logic.rs"), '#[cfg(test)]\nmod fixture {\n  fn helper() { panic!("fixture"); }\n}\n');
      }
      const stage = spawnSync("git", ["add", "crates"], { cwd: root, env, windowsHide: true });
      expect(stage.status).toBe(0);
      const run = (cwd) => spawnSync(process.execPath, [script, "HEAD"], {
        cwd, env, encoding: "utf8", windowsHide: true,
      });
      const directories = [root, join(root, "crates")];
      for (const cwd of directories) {
        const clean = run(cwd);
        expect(clean.status, clean.stderr).toBe(0);
      }
      const untracked = join(root, "crates/new module.rs");
      writeFileSync(untracked, 'fn failed() { panic!("synthetic"); }\n');
      writeFileSync(join(root, "crates/tests/untracked.rs"), 'fn fixture() { panic!("synthetic"); }\n');
      const index = () => {
        const result = spawnSync("git", ["ls-files", "--stage"], {
          cwd: root, env, encoding: "utf8", windowsHide: true,
        });
        expect(result.status, result.stderr).toBe(0);
        return result.stdout;
      };
      const previousIndex = index();
      writeFileSync(join(root, "hosted/server/src/logic.rs"),
        '#[cfg(test)]\nfn helper() { panic!("fixture"); }\nfn real() { eprintln!("warning"); dbg!(0); }\n');
      writeFileSync(join(root, "hosted/worker/src/main.rs"), 'fn main() { println!("usage"); panic!("bad"); }\n');
      for (const cwd of directories) {
        const rejected = run(cwd);
        expect(rejected.status, rejected.stderr).toBe(1);
        expect(rejected.stderr).toContain("[panic] crates/new module.rs");
        expect(rejected.stderr).toContain("[debug/print] hosted/server/src/logic.rs");
        expect(rejected.stderr).toContain("[panic] hosted/worker/src/main.rs");
        expect(rejected.stderr).not.toContain("[debug/print] hosted/worker/src/main.rs");
        expect(rejected.stderr).not.toContain("[panic] hosted/server/src/logic.rs");
        expect(rejected.stderr).not.toContain("ignored.rs");
        expect(rejected.stderr).not.toContain("tests/untracked.rs");
        expect(index()).toBe(previousIndex);
      }
      writeFileSync(join(root, "hosted/worker/src/main.rs"), 'fn main() { println!("usage"); }\n');
      writeFileSync(join(root, "hosted/server/src/logic.rs"), 'fn report() { eprintln!("warning"); }\n');
      writeFileSync(untracked, "fn safe() {}\n");
      for (const cwd of directories) {
        const clean = run(cwd);
        expect(clean.status, clean.stderr).toBe(0);
        expect(index()).toBe(previousIndex);
      }
      const nonCode = [
        '// panic!("comment"); todo!(); unimplemented!(); dbg!(); println!(); mem::forget(());',
        '/* nested /* panic!("comment"); */ println!("comment"); */',
        'const NOTICE: &str = "panic!(); todo!(); unimplemented!(); dbg!(); print!(); eprint!(); println!(); eprintln!(); mem::forget(());";',
        String.raw`const ESCAPED: &str = "escaped \" panic!(message)";`,
        'const MULTILINE: &str = "message',
        'panic!(message); todo!(); mem::forget(());',
        '";',
        'const RAW: &str = r##"raw message',
        'panic!("message"); "# is not the closing delimiter',
        'unimplemented!(); eprintln!("message");',
        '"##;',
        'const BYTES: &[u8] = br#"panic!(); println!();"#;',
      ].join("\n") + "\n";
      writeFileSync(untracked, nonCode);
      const acceptedText = run(root);
      expect(acceptedText.status, acceptedText.stderr).toBe(0);
      expect(index()).toBe(previousIndex);
      for (const [code, rule] of [
        ['fn failed() { let fixture = Some(1).unwrap(); panic!("real"); }', "panic"],
        ['fn failed() { let value = Some(1).expect("fixture"); panic!("real"); }', "panic"],
        [String.raw`fn failed() { let quote = '"'; panic!("real"); }`, "panic"],
        ['fn failed() { let text = r#"panic!(text)"#; /* comment */ panic!("real"); }', "panic"],
        ['fn failed() { let fixture = Some(1).unwrap(); todo!(); }', "todo/unimplemented"],
        ['fn failed() { let fixture = Some(1).unwrap(); dbg!(1); }', "debug/print"],
        ['fn failed() { let fixture = Some(1).unwrap(); mem::forget(()); }', "mem::forget"],
      ]) {
        writeFileSync(untracked, nonCode + code + "\n");
        const rejected = run(root);
        expect(rejected.status, rejected.stderr).toBe(1);
        expect(rejected.stderr).toContain(`[${rule}] crates/new module.rs`);
        expect(index()).toBe(previousIndex);
      }
      writeFileSync(untracked, "fn safe() {}\n");
      writeFileSync(source, patch + 'fn failed() { panic!("synthetic"); }\n');
      expect(spawnSync("git", ["add", "crates"], { cwd: root, env, windowsHide: true }).status).toBe(0);
      for (const cwd of directories) {
        const rejected = run(cwd);
        expect(rejected.status).toBe(1);
        expect(rejected.stderr).toContain("[panic] crates/source.rs");
        expect(rejected.stderr).not.toContain("ENOBUFS");
      }
      const existing = [
        'fn existing() { panic!("unchanged baseline"); }',
        "/* unchanged opening comment",
        "padding\n".repeat(8),
        "comment placeholder",
        "*/",
        'const RAW: &str = r##"unchanged opening raw string',
        "padding\n".repeat(8),
        "raw placeholder",
        '"##;',
      ].join("\n") + "\n";
      writeFileSync(source, existing);
      for (const args of [["add", "crates"], ["commit", "--quiet", "-m", "synthetic lexical context"]]) {
        const result = spawnSync("git", args, { cwd: root, env, encoding: "utf8", windowsHide: true });
        expect(result.status, result.stderr).toBe(0);
      }
      const baselineIndex = index();
      const changed = existing
        .replace("comment placeholder", 'panic!("comment text");')
        .replace("raw placeholder", 'panic!("raw string text");');
      writeFileSync(source, changed);
      const acceptedContext = run(root);
      expect(acceptedContext.status, acceptedContext.stderr).toBe(0);
      expect(index()).toBe(baselineIndex);
      expect(spawnSync("git", ["add", "crates"], { cwd: root, env, windowsHide: true }).status).toBe(0);
      const stagedContextIndex = index();
      const acceptedStagedContext = run(root);
      expect(acceptedStagedContext.status, acceptedStagedContext.stderr).toBe(0);
      expect(index()).toBe(stagedContextIndex);
      writeFileSync(source, changed + 'fn failed() { panic!("new code"); }\n');
      const rejectedContext = run(root);
      expect(rejectedContext.status, rejectedContext.stderr).toBe(1);
      expect(rejectedContext.stderr).toContain("[panic] crates/source.rs");
      expect(index()).toBe(stagedContextIndex);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  }, 30_000);
});
