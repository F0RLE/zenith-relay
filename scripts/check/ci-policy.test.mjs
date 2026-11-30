import { describe, expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const releasePush = "github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')";

function workflow(name) {
  return Bun.YAML.parse(readFileSync(new URL(`../../.github/workflows/${name}`, import.meta.url), "utf8"));
}

function needs(job) {
  return Array.isArray(job.needs) ? job.needs : [job.needs];
}

test("Desktop keeps its packaging path without setting a Desktop target for Hosted", () => {
  const config = Bun.TOML.parse(readFileSync(new URL("../../.cargo/config.toml", import.meta.url), "utf8"));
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
      expect(existsSync(new URL(`../../${directory}/Cargo.toml`, import.meta.url))).toBe(true);
    }
  }
});

test("Hosted checks compile and test without a Desktop checkout", () => {
  const web = workflow("build.yml").jobs["check-web"];
  const checkout = web.steps.find(step => step.uses?.startsWith("actions/checkout@"));
  const paths = checkout.with["sparse-checkout"].trim().split(/\r?\n/);
  expect(paths).toContain("hosted");
  expect(paths).toContain("shared/frontend");
  expect(paths.some(path => /^(?:\.|desktop)(?:\/|$)/.test(path))).toBe(false);
  expect(web.steps.find(step => step.run?.includes("cargo test --locked --manifest-path hosted/server/Cargo.toml")).run)
    .toContain("test ! -e desktop");
});

test("Hosted recovery checks provision a disposable S3 toolchain before running ignored tests", () => {
  const server = workflow("build.yml").jobs["check-web"].steps.find(step => step.env?.RELAY_HOSTED_TEST_WEB);
  const setup = server.run.split("cargo test --locked")[0];
  expect(setup).toMatch(/apt-get install .*pgbackrest/);
  for (const module of ["minio", "mc"]) {
    expect(setup).toMatch(new RegExp(`go install github\\.com/minio/${module}@v0\\.0\\.0-\\d{14}-[a-f0-9]{12}\\b`));
  }
  for (const variable of ["PGBACKREST", "MINIO", "MINIO_CLIENT"]) {
    expect(setup).toContain(`export RELAY_TEST_${variable}=`);
  }
  expect(server.run).toContain('-- --include-ignored --test-threads=2 "${skip[@]}"');
  expect(server["continue-on-error"]).toBeUndefined();
});

test("Hosted capacity and shared-worker scenarios still run as required checks", () => {
  const server = workflow("build.yml").jobs["check-web"].steps.find(step => step.env?.RELAY_HOSTED_TEST_WEB);
  expect(server.run).toContain("edge_proxy_cases::websocket_load::hosted_websocket_capacity_1000_with_caddy");
  expect(server.run).toContain("workspace_dispatch_cases::two_text_workers_share_workspace_limits_and_idempotency");
  expect(server.run).toContain("workspace_dispatch_cases::two_text_workers_serve_small_workspaces_under_continuous_shared_supply_load");
  expect(server.run).toContain('for name in "$socket_load" "${workspace_load[@]}"; do');
  expect(server.run).toContain('grep -Fxq "$name: test" <<< "$cases"');
  expect(server.run).toContain('skip+=(--skip "$name")');
  expect(server.run).toContain('--test request_selection -- --ignored --exact --test-threads=1 --show-output "${workspace_load[@]}"');
  expect(server.run).toContain('--test request_selection -- --ignored --exact --test-threads=1 "$socket_load"');
});

test("Hosted HTTPS checks verify the documented Caddy archive before running it", () => {
  const server = workflow("build.yml").jobs["check-web"].steps.find(step => step.env?.RELAY_HOSTED_TEST_WEB);
  const readme = readFileSync(new URL("../../hosted/server/README.md", import.meta.url), "utf8");
  const version = /with Caddy (\d+\.\d+\.\d+) and a disposable/.exec(readme)?.[1];
  expect(version).toBeDefined();
  expect(server.run).toContain(`/releases/download/v${version}/caddy_${version}_linux_amd64.tar.gz`);
  expect(server.run).toMatch(/[a-f0-9]{64} \| sha256sum --check\n\s+tar -xzf caddy\.tar\.gz caddy/);
});

test("Hosted CI builds both installer formats without publishing", () => {
  const hosted = workflow("hosted-installer.yml");
  expect(hosted.permissions).toEqual({ contents: "read" });
  expect(hosted.on.pull_request.paths).toContain("hosted/**");
  expect(hosted.on.push.paths).toEqual(hosted.on.pull_request.paths);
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
    expect(plan.steps.at(-1).run).toBe('bun scripts/check/ci-plan.mjs >> "$GITHUB_OUTPUT"');
    expect(plan.steps.at(-1)["continue-on-error"]).toBeUndefined();
    for (const name of ["check-runtime", "check-windows", "check-ui", "check-web"]) {
      expect(needs(build.jobs[name])).toEqual(["check-plan"]);
      expect(build.jobs[name].if).toBe("${{ !cancelled() && (needs.check-plan.result == 'skipped' || needs.check-plan.result == 'success') && needs.check-plan.outputs.run-checks != 'false' }}");
      expect(build.jobs[name]["continue-on-error"]).toBeUndefined();
    }
  });

  test("documentation checks use locked dependencies and cannot be skipped silently", () => {
    const steps = build.jobs["check-runtime"].steps;
    const install = steps.findIndex((step) => step.run === "bun install --frozen-lockfile"
      && step["working-directory"] === "desktop/frontend");
    const scripts = steps.findIndex((step) => step.run === "bun test ./scripts/check ./scripts/lib ./scripts/maintenance ./scripts/build");
    const docs = steps.findIndex((step) => step.run === "bun ./scripts/check/check-docs.mjs");
    expect(install).toBeGreaterThan(-1);
    expect(scripts).toBeGreaterThan(install);
    expect(docs).toBeGreaterThan(install);
    expect(steps[docs].if).toBeUndefined();
    expect(steps[docs]["continue-on-error"]).toBeUndefined();
  });

  test("retired server manifests and deployment are not part of supported builds", () => {
    for (const path of ["relay-server/Cargo.toml", ".github/workflows/relay-server.yml"]) {
      expect(existsSync(new URL(`../../${path}`, import.meta.url))).toBe(false);
    }
    expect(JSON.stringify(build)).not.toContain("relay-server/");
    const dependabot = Bun.YAML.parse(readFileSync(new URL("../../.github/dependabot.yml", import.meta.url), "utf8"));
    expect(dependabot.updates.filter((update) => update["package-ecosystem"] === "cargo")
      .map((update) => update.directory).sort()).toEqual(["/crates/relay-core", "/desktop/src-tauri", "/hosted/server"]);
  });

  test("an older pull request run is cancelled, but a tag or manual run is not", () => {
    expect(build.concurrency["cancel-in-progress"]).toBe("${{ github.event_name == 'pull_request' }}");
  });

  test("pull requests and main run checks, including the Windows Rust tests", () => {
    expect(build.jobs["check-windows"]["runs-on"]).toBe("windows-latest");
    const steps = build.jobs["check-windows"].steps;
    const compile = steps.findIndex((step) => step.name === "Compile Windows Rust tests");
    const run = steps.findIndex((step) => step.name === "Run Windows Rust tests");
    expect(compile).toBeGreaterThan(-1);
    expect(run).toBeGreaterThan(compile);
    expect(steps[compile].run).toBe("cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked --no-run --timings");
    expect(build.jobs["check-windows"].steps.at(-1).run)
      .toContain("cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked -- --test-threads=1");
    expect(build.jobs.build.needs).toBeUndefined();
    expect(needs(build.jobs["publish-release"])).toEqual(["check", "check-windows", "check-web", "build"]);
  });

  test("Hosted server and web build checks run independently and gate publication", () => {
    const web = build.jobs["check-web"];
    expect(web).toBeDefined();
    expect(web.defaults.run["working-directory"]).toBe("hosted/web");
    expect(web["continue-on-error"]).toBeUndefined();
    for (const command of [
      "bun install --frozen-lockfile",
      "bun run test",
      "bun audit",
      "bun run build",
    ]) {
      const step = web.steps.find((step) => step.run === command);
      expect(step, command).toBeDefined();
      expect(step.if).toBeUndefined();
      expect(step["continue-on-error"]).toBeUndefined();
    }
    expect(web.steps.some((step) => step.run?.startsWith("bunx --no-install playwright install")
      && step.run.includes("chromium"))).toBe(true);
    expect(needs(build.jobs["publish-release"])).toContain("check-web");
    const bootstrap = web.steps.find(step => step.run?.includes("cargo test --locked --manifest-path hosted/server/Cargo.toml"));
    expect(bootstrap?.env.RELAY_HOSTED_TEST_WEB).toBe("1");
    expect(bootstrap?.run).toContain("--include-ignored");
  });

  test("Desktop browser shards run independently without cancelling the remaining coverage", () => {
    const ui = build.jobs["check-ui"];
    expect(needs(ui)).toEqual(["check-plan"]);
    expect(ui["continue-on-error"]).toBeUndefined();
    expect(ui.strategy["fail-fast"]).toBe(false);
    expect(ui.strategy.matrix.shard).toEqual([1, 2, 3, 4]);
    expect(ui.defaults.run["working-directory"]).toBe("desktop/frontend");
    const run = ui.steps.find((step) => step.name === "Run browser tests");
    expect(run.run).toBe("bun run test:e2e --shard=${{ matrix.shard }}/${{ strategy.job-total }}");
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
    expect(needs(gate)).toEqual(["check-plan", "check-runtime", "check-ui", "check-windows", "check-web", "check-hosted-ui"]);
    expect(gate.if).toBe("always() && needs.check-plan.outputs.run-checks != 'false'");
    expect(gate["continue-on-error"]).toBeUndefined();
    expect(gate.steps).toHaveLength(1);
    const step = gate.steps[0];
    expect(step.shell).toBe("pwsh");
    expect(step.env).toEqual({
      PLAN_RESULT: "${{ needs.check-plan.result }}",
      RUNTIME_RESULT: "${{ needs.check-runtime.result }}",
      UI_RESULT: "${{ needs.check-ui.result }}",
      WINDOWS_RESULT: "${{ needs.check-windows.result }}",
      WEB_RESULT: "${{ needs.check-web.result }}",
      HOSTED_UI_RESULT: "${{ needs.check-hosted-ui.result }}",
    });
    expect(step.run.trim()).toBe([
      "if ($env:PLAN_RESULT -notin @('success', 'skipped')) { exit 1 }",
      "$results = @($env:RUNTIME_RESULT, $env:UI_RESULT, $env:WINDOWS_RESULT, $env:WEB_RESULT, $env:HOSTED_UI_RESULT)",
      "if (@($results | Where-Object { $_ -ne 'success' }).Count -gt 0) {",
      "  exit 1",
      "}",
    ].join("\n"));
    expect(step.if).toBeUndefined();
    expect(step["continue-on-error"]).toBeUndefined();
  });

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
    for (const name of ["build.yml", "pr-metadata.yml"]) {
      for (const job of Object.values(workflow(name).jobs)) {
        for (const step of job.steps ?? []) {
          if (step.uses && !step.uses.startsWith("./")) expect(step.uses).toMatch(/^[\w.-]+\/[\w./-]+@[a-f0-9]{40}$/);
        }
      }
    }
  });

  test("RustSec is refreshed once and both lockfiles use that recorded snapshot", () => {
    const steps = build.jobs["check-runtime"].steps;
    const hostedFetch = steps.findIndex(step => step.run === "cargo fetch --manifest-path hosted/server/Cargo.toml --locked");
    expect(hostedFetch).toBeGreaterThan(-1);
    expect(steps[hostedFetch].if).toBeUndefined();
    expect(steps[hostedFetch]["continue-on-error"]).toBeUndefined();
    const prepare = steps.findIndex((step) => step.name === "Prepare RustSec advisory database");
    expect(steps[prepare].run).toContain("fetch --depth=1 origin refs/heads/main");
    expect(steps[prepare].run).toContain("RustSec snapshot: %H (%cI)");
    for (const file of ["crates/relay-core/Cargo.lock", "desktop/src-tauri/Cargo.lock", "hosted/server/Cargo.lock"]) {
      const audit = steps.findIndex((step) => step.run?.startsWith("cargo audit ") && step.run.includes(file));
      expect(audit).toBeGreaterThan(prepare);
      expect(audit).toBeGreaterThan(hostedFetch);
      expect(steps[audit].run).toContain('--db "$RUSTSEC_ADVISORY_DB" --no-fetch');
      expect(steps[audit]["continue-on-error"]).toBeUndefined();
    }
  });

  test("Dependabot maintains the actual Bun lockfiles for Desktop and web", () => {
    const config = Bun.YAML.parse(readFileSync(new URL("../../.github/dependabot.yml", import.meta.url), "utf8"));
    expect(config.updates.filter((entry) => entry["package-ecosystem"] === "bun").map((entry) => entry.directory).sort()).toEqual(["/desktop/frontend", "/hosted/web"]);
    expect(config.updates.some((entry) => entry["package-ecosystem"] === "npm")).toBe(false);
    for (const directory of ["desktop/frontend", "hosted/web"]) expect(existsSync(new URL(`../../${directory}/bun.lock`, import.meta.url))).toBe(true);
  });

  test("Linux checks use the canonical archive for direct and mirror-list APT sources", () => {
    for (const jobName of ["check-runtime", "check-ui", "check-web"]) {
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
    const core = steps.findIndex((step) => step.run === "cargo test --manifest-path crates/relay-core/Cargo.toml --locked");
    const load = steps.findIndex((step) => step.name === "Bounded pool admission under contention");
    expect(core).toBeGreaterThan(-1);
    expect(load).toBeGreaterThan(core);
    expect(steps[load].run).toBe("cargo test --manifest-path crates/relay-core/Cargo.toml --locked --lib large_mixed_queue_reaches_per_principal_limit_without_starvation -- --ignored");
    expect(steps[load].if).toBeUndefined();
    expect(steps[load]["continue-on-error"]).toBeUndefined();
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
    const script = fileURLToPath(new URL("./check-agent-guardrails.mjs", import.meta.url));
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
  });

  test("checks large patches and untracked sources without changing the index", () => {
    const root = mkdtempSync(join(tmpdir(), "zenith-guardrails-test-"));
    const script = fileURLToPath(new URL("./check-agent-guardrails.mjs", import.meta.url));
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
      for (const cwd of directories) {
        const rejected = run(cwd);
        expect(rejected.status, rejected.stderr).toBe(1);
        expect(rejected.stderr).toContain("[panic] crates/new module.rs");
        expect(rejected.stderr).not.toContain("ignored.rs");
        expect(rejected.stderr).not.toContain("tests/untracked.rs");
        expect(index()).toBe(previousIndex);
      }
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
