import { describe, expect, test } from "bun:test";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { basename, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { cargoArguments } from "../build/cargo.mjs";
import { repoRoot } from "../lib/rust-env.mjs";
import { tauriInvocation } from "../lib/tauri-env.mjs";

const root = fileURLToPath(new URL("../../", import.meta.url));
const read = (path) => readFileSync(resolve(root, path), "utf8");
const json = (path) => JSON.parse(read(path));

describe("Desktop and Hosted repository layout", () => {
  test("shared account services cannot depend on Desktop state or Tauri", () => {
    const core = Bun.TOML.parse(read("crates/relay-core/Cargo.toml"));
    expect(Object.keys(core.dependencies).some(name => name.startsWith("tauri"))).toBe(false);
    const visit = (directory) => {
      for (const entry of readdirSync(resolve(root, directory), { withFileTypes: true })) {
        const path = `${directory}/${entry.name}`;
        if (entry.isDirectory()) visit(path);
        else if (entry.name.endsWith(".rs")) {
          expect(read(path)).not.toMatch(/\b(?:tauri::|crate::local_pool::|crate::diagnostics::)/);
        }
      }
    };
    visit("crates/relay-core/src/providers/chatgpt/connector");
    expect(existsSync(resolve(root, "crates/relay-core/tests/host_management.rs"))).toBe(true);
    expect(existsSync(resolve(root, "desktop/src-tauri/src/local_pool/accounts/oauth.rs"))).toBe(false);
  });

  test("core policy, transport and inventory modules do not import the gateway", () => {
    const src = "crates/relay-core/src";
    for (const name of ["diagnostics", "failure_policy", "model_metadata", "pricing", "scheduler", "sources", "transport", "usage"]) {
      const files = [`${src}/${name}.rs`, ...new Bun.Glob(`${src}/${name}/**/*.rs`).scanSync({ cwd: root })];
      for (const file of files) {
        expect(read(file), file).not.toMatch(/\b(?:crate|super)::gateway\b|\bgateway\s*::/);
      }
    }
  });

  test("core integration scenarios are registered by their target, not hidden in support", () => {
    const tests = resolve(root, "crates/relay-core/tests");
    for (const file of new Bun.Glob("support/**/*.rs").scanSync({ cwd: tests })) {
      expect(readFileSync(resolve(tests, file), "utf8"), file).not.toMatch(/^\s*#\[(?:tokio::)?test\b/m);
    }
    // Cargo discovers the top-level targets but silently skips unregistered child files.
    for (const name of ["accounts", "gateway", "scheduler"]) {
      const modules = new Set([resolve(tests, `${name}.rs`)]);
      for (const file of modules) {
        const paths = readFileSync(file, "utf8").matchAll(/^#\[path = "([^"]+\.rs)"\]\s*mod \w+;/gm);
        for (const [, path] of paths) modules.add(resolve(dirname(file), path));
      }
      const scenarios = new Bun.Glob(`${name}/**/*.rs`).scanSync({ cwd: tests, absolute: true });
      expect([...scenarios].filter(file => !modules.has(file))).toEqual([]);
    }
  });

  test("keeps independent packages and their lockfiles in product directories", () => {
    for (const directory of ["desktop/frontend", "hosted/web"]) {
      const pkg = json(`${directory}/package.json`);
      expect(pkg.scripts.build).toBeString();
      expect(existsSync(resolve(root, directory, "bun.lock"))).toBe(true);
    }
    expect(json("package.json").scripts["web:dev"]).toBe("bun run --cwd hosted/web dev");
    expect(json("hosted/web/package.json").scripts.dev).toBe("vite build --watch");
    expect(read("hosted/web/index.html")).toContain('src="/src/main.tsx"');
    expect(existsSync(resolve(root, "hosted/web/preview.html"))).toBe(false);
  });

  test("every Hosted integration script is reachable from a browser check", () => {
    const web = resolve(root, "hosted/web");
    const entries = new Set();
    const addEntry = (file, path) => {
      expect(path, file).toStartWith("tests/integration/");
      expect(existsSync(resolve(web, path)), `${file} -> ${path}`).toBe(true);
      entries.add(resolve(web, path));
    };
    for (const pattern of ["hosted/server/{src,tests}/**/*.rs", "hosted/deploy/**/*.sh"]) {
      for (const file of new Bun.Glob(pattern).scanSync({ cwd: root })) {
        for (const [, path] of read(file).matchAll(/(?:["']|hosted\/web\/)(tests\/[\w./-]+\.mjs)["']/g)) {
          if (path.startsWith("tests/fixtures/")) continue; // Server-local scripts.
          addEntry(file, path);
        }
      }
    }
    const built = json("hosted/web/package.json").scripts["test:built"];
    for (const [path] of built.matchAll(/tests\/[\w./-]+\.mjs/g)) addEntry("test:built", path);
    const js = new Bun.Transpiler({ loader: "js" });
    for (const file of entries) {
      for (const { path } of js.scan(readFileSync(file, "utf8")).imports) {
        if (!path.startsWith(".")) continue;
        const target = resolve(dirname(file), path);
        expect(existsSync(target), `${file} -> ${path}`).toBe(true);
        if (target.endsWith(".mjs")) entries.add(target);
      }
    }
    const scripts = new Bun.Glob("tests/integration/**/*.mjs").scanSync({ cwd: web, absolute: true });
    expect([...scripts].filter(file => !entries.has(file))).toEqual([]);
  });

  test("each app keeps its frontend and native version in sync", () => {
    const desktop = Bun.TOML.parse(read("desktop/src-tauri/Cargo.toml")).package.version;
    const hosted = Bun.TOML.parse(read("hosted/server/Cargo.toml")).package.version;
    expect(json("desktop/src-tauri/tauri.conf.json").version).toBe(desktop);
    expect(json("desktop/frontend/package.json").version).toBe(desktop);
    expect(json("hosted/web/package.json").version).toBe(hosted);
  });

  test("native packaging resolves its frontend, license and shared core", () => {
    const nativeRoot = resolve(root, "desktop/src-tauri");
    const config = json("desktop/src-tauri/tauri.conf.json");
    for (const command of [config.build.beforeDevCommand, config.build.beforeBuildCommand]) {
      expect(resolve(nativeRoot, command.cwd)).toBe(resolve(root, "desktop/frontend"));
    }
    expect(resolve(nativeRoot, config.build.frontendDist)).toBe(resolve(root, "desktop/frontend/dist"));
    expect(resolve(nativeRoot, config.bundle.licenseFile)).toBe(resolve(root, "LICENSE"));
    const native = Bun.TOML.parse(read("desktop/src-tauri/Cargo.toml"));
    expect(resolve(nativeRoot, native.dependencies["zenith-relay-core"].path)).toBe(resolve(root, "crates/relay-core"));
  });

  test("Hosted keeps WebAuthn separate from the Desktop HTTP transport", () => {
    const hosted = Bun.TOML.parse(read("hosted/server/Cargo.toml"));
    const packages = Bun.TOML.parse(read("hosted/server/Cargo.lock")).package.map(pkg => pkg.name);
    expect(hosted.dependencies["zenith-relay-core"]["default-features"]).toBe(false);
    expect(packages).toContain("webauthn-rs");
    expect(packages).not.toContain("btls-sys");
    expect(packages).not.toContain("wreq");
  });

  test("shared catalog assets live inside the core package rather than the repository root", () => {
    const core = resolve(root, "crates/relay-core");
    let includes = 0;
    for (const path of [
      "src/model_metadata/order.rs", "src/model_metadata/protocol_policy.rs",
      "src/model_metadata/export.rs", "examples/export_model_catalog.rs",
    ]) {
      const source = resolve(core, path);
      for (const match of readFileSync(source, "utf8").matchAll(/include_str!\("([^"]+)"\)/g)) {
        const asset = resolve(dirname(source), match[1]);
        expect(asset).toBe(resolve(core, "catalog", basename(match[1])));
        expect(() => JSON.parse(readFileSync(asset, "utf8"))).not.toThrow();
        includes++;
      }
    }
    expect(includes).toBe(5);
  });

  test("build diagnostics and default exports stay under the local artifact directory", () => {
    expect(read("scripts/build/tauri-build.mjs"))
      .toContain('join(repoRoot(), ".build", "desktop", "desktop-build.log")');
    expect(read("crates/relay-core/examples/export_model_catalog.rs"))
      .toContain('.join("../../.build/output/model-catalog")');
  });

  test("Tauri wrappers use the desktop project without changing repository ownership", () => {
    expect(resolve(repoRoot())).toBe(resolve(root));
    const cli = resolve(root, "desktop/frontend/node_modules/@tauri-apps/cli/tauri.js");
    if (existsSync(cli)) expect(tauriInvocation(["--help"]).args[0]).toBe(cli);
    for (const wrapper of ["tauri-build", "tauri-dev"]) {
      expect(read(`scripts/build/${wrapper}.mjs`)).toContain('cwd: join(repoRoot(), "desktop")');
    }
  });

  test("repository checks select the locked Rust targets and both frontends", () => {
    expect(cargoArguments(["agent-check", "--features", "local-account-workspace"])).toEqual([
      "check", "--workspace", "--all-targets", "--locked", "--message-format=short",
      "--features", "local-account-workspace",
    ]);
    expect(cargoArguments(["test", "--locked"])).toEqual(["test", "--locked"]);
    const { scripts } = json("package.json");
    for (const [name, directory] of [
      ["core", "crates/relay-core"], ["desktop", "desktop/src-tauri"], ["hosted", "hosted/server"], ["worker", "hosted/worker"],
    ]) {
      expect(scripts[`check:${name}`]).toBe(`bun scripts/build/cargo.mjs agent-check --manifest-path ${directory}/Cargo.toml`);
      expect(scripts["check:rust"].split(" && ")).toContain(`bun run check:${name}`);
      expect(existsSync(resolve(root, directory, "Cargo.lock"))).toBe(true);
    }
    expect(scripts["check:hosted:local"]).toBe("bun run check:hosted --features local-account-workspace");
    expect(scripts["check:rust"].split(" && ")).toContain("bun run check:hosted:local");
    expect(scripts.check.split(" && ")).toEqual([
      "bun run check:rust", "bun run --cwd desktop/frontend check", "bun run --cwd hosted/web check",
    ]);
    for (const directory of ["desktop/frontend", "hosted/web"]) {
      expect(json(`${directory}/package.json`).scripts.check).toBeString();
    }
  });

  test("Hosted has no Tauri dependency and release packaging selects Desktop", () => {
    const hosted = json("hosted/web/package.json");
    expect(Object.keys({ ...hosted.dependencies, ...hosted.devDependencies }).some(name => name.startsWith("@tauri-apps/"))).toBe(false);
    const workflow = Bun.YAML.parse(read(".github/workflows/build.yml"));
    const bundle = workflow.jobs.build.steps.find(step => step.uses?.startsWith("tauri-apps/tauri-action@"));
    expect(bundle.with.projectPath).toBe("desktop");
  });
});
