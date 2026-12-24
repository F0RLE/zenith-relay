// Plain command descriptions shared by local verification and CI.
export const manifests = {
  core: "crates/relay-core/Cargo.toml",
  native: "desktop/src-tauri/Cargo.toml",
  hosted: "hosted/server/Cargo.toml",
  worker: "hosted/worker/Cargo.toml",
};

export function step(label, args, directory = ".", lane = "preflight") {
  return { label, args, directory, lane };
}

export function cargo(label, ...args) {
  return step(label, ["scripts/build/cargo.mjs", ...args], ".", "rust");
}

// A Cargo filter that matches zero tests still exits successfully. Discover
// ignored cases using exactly the same manifest, features and target first.
export function inventory(label, target, requiredTests) {
  return { ...cargo(`Discover ${label}`, "test", "--locked", ...target, "--", "--ignored", "--list"), requiredTests };
}

export function isolated(label, target, names) {
  return [
    inventory(label, target, names),
    cargo(label, "test", "--locked", ...target, "--", "--ignored", "--exact", "--test-threads=1", ...names),
  ];
}

export function preflight(base, { guardrails = true, duplicates = true } = {}) {
  const steps = [step("Script tests", ["run", "test:scripts"]), step("Documentation", ["run", "check:docs"])];
  for (const [name, enabled] of [["agent-guardrails", guardrails], ["duplicate-code", duplicates]]) {
    if (enabled) steps.push(step(name, [`scripts/check/check-${name}.mjs`, ...(base ? [base] : [])]));
  }
  return steps;
}

export function frontend(lane) {
  const desktop = lane === "desktop";
  const directory = desktop ? "desktop/frontend" : "hosted/web";
  return [
    step(desktop ? "Desktop UI tests" : "Hosted web tests", ["run", desktop ? "test:unit" : "test"], directory, lane),
    step(desktop ? "Desktop UI build and budgets" : "Hosted web build", ["run", "build"], directory, lane),
  ];
}

export function compiler(name) {
  return step(`Rust compiler: ${name}`, ["run", `check:${name}`], ".", "rust");
}

export function rustFormat(area, { write = false } = {}) {
  const manifest = manifests[area];
  return cargo(`${write ? "Format Rust" : "Rust formatting"}: ${manifest}`, "fmt", "--manifest-path", manifest,
    "--all", ...(write ? [] : ["--", "--check"]));
}

export function rustFormatSteps(options) {
  return Object.keys(manifests).map(area => rustFormat(area, options));
}

export function rustLint(area, features = []) {
  const manifest = manifests[area];
  const target = ["--manifest-path", manifest];
  const lint = [...target, ...(area === "native" ? ["--workspace"] : []), ...features, "--all-targets", "--locked"];
  return cargo(`Rust lint: ${manifest}`, "clippy", ...lint, "--", "-D", "warnings");
}

export function rustTests(area) {
  const manifest = manifests[area];
  return cargo(`Rust tests: ${manifest}`, "test", "--manifest-path", manifest, "--locked",
    ...(area === "native" ? ["--", "--test-threads=1"] : []));
}

export function localAccountTests() {
  return cargo("Hosted local account workspace tests", "test", "--locked", "--manifest-path", manifests.hosted,
    "--features", "local-account-workspace", "--lib");
}

export function companionTests(area, windows = process.platform === "win32") {
  const packages = area === "native"
    ? ["zenith-relay-hosted-device", ...(windows ? ["zenith-relay-windows-power", "zenith-relay-windows-launch"] : [])]
    : ["zenith-relay-hosted-device", "zenith-relay-vault-envelope"];
  return cargo(`${area === "native" ? "Desktop" : "Hosted"} companion library tests`,
    "test", "--locked", "--manifest-path", manifests[area], "--lib", ...packages.flatMap(name => ["-p", name]));
}
