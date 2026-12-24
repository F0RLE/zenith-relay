import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { dirname, extname, relative, resolve, sep } from "node:path";
import { readLocalePack } from "../../desktop/frontend/build/localePacks.mjs";
import { accountMoveErrors, accountMoveLimit, accountMoveTooLarge } from "../../shared/frontend/accounts/transfer/accountMove.ts";
import { sameRowProps, sameSnapshot } from "../../shared/frontend/collections/sameSnapshot.ts";
import { hostedOwnerSections } from "../../shared/frontend/hosted/hostedOwnerWorkspace.ts";
import { poolPickerModel } from "../../shared/frontend/pool/poolPickerModel.ts";
import { operationalStatusTone, poolStatusCounts, poolStatusRank } from "../../shared/frontend/pool/poolStatus.ts";
import { nextOptionIndex } from "../../shared/frontend/ui/optionMenuLayout.ts";

const root = resolve(import.meta.dir, "../..");
const shared = resolve(root, "shared/frontend");
const clients = ["desktop/frontend", "hosted/web"];
const sharedName = file => relative(shared, file).replaceAll("\\", "/");
const parsers = new Map(["ts", "tsx", "js"].map(loader => [`.${loader}`, new Bun.Transpiler({ loader })]));
parsers.set(".mjs", parsers.get(".js"));
const modules = new Map();

function scan(file) {
  if (!modules.has(file)) {
    const text = readFileSync(file, "utf8");
    if (extname(file) === ".css") {
      // Relay stylesheets use literal @import paths. Ignore commented-out imports.
      const css = text.replace(/\/\*[\s\S]*?\*\//g, "");
      const imports = Array.from(css.matchAll(/^\s*@import\s+(?:url\(\s*)?["']([^"']+)["']/gm), match => ({ path: match[1] }));
      modules.set(file, { imports });
    } else {
      modules.set(file, parsers.get(extname(file)).scan(text));
    }
  }
  return modules.get(file);
}

function files(directory, pattern) {
  return Array.from(new Bun.Glob(pattern).scanSync({ cwd: directory, absolute: true }));
}

const sharedFiles = files(shared, "**/*.{ts,tsx,css}");
const fixtures = sharedFiles.filter(file => sharedName(file).startsWith("test-fixtures/"));
const sources = sharedFiles.filter(file => !fixtures.includes(file));

test("the pool picker preserves selected identities and order, not stale revisions or lost eligibility", () => {
  const account = { id: "account:1", kind: "account", name: "Alpha", tone: "ready", plan: "chatgpt_plus" };
  const source = { id: "source:1", kind: "api", name: "Beta", tone: "warning" };
  const blocked = { ...account, id: "account:2", tone: "error", unavailable: "signIn" };
  const rows = [account, source, blocked];
  const filters = { view: "all", plan: "all", health: "all", query: "", unknownPlan: "?" };
  const picked = new Set([source.id, blocked.id, account.id]);
  const both = poolPickerModel(rows, picked, filters);
  expect(both.selected).toEqual([source, account]);
  expect(both.shownIds).toEqual([account.id, source.id]);
  expect(both.shown.checked && both.canToggleShown).toBe(true);
  const filtered = poolPickerModel(rows, picked, { ...filters, query: " plus ", health: "cooldown" });
  expect(filtered.activeHealth).toBe("all");
  expect(filtered.plans).toEqual([{ id: "plus", label: "Plus" }]);
  expect(filtered.shownIds).toEqual([account.id]);
  expect(filtered.selected).toEqual(both.selected);
  const exclusive = { ...filters, separateKinds: true };
  expect(poolPickerModel(rows, new Set(), exclusive).canToggleShown).toBe(false);
  const onlyApi = poolPickerModel(rows, picked, exclusive);
  expect(onlyApi.selected).toEqual([source]);
  expect(onlyApi.selectable(account)).toBe(false);
  const changed = poolPickerModel([{ ...source, id: "source:1:2" }, blocked], picked, exclusive);
  expect(changed.selectedKind).toBeUndefined();
  expect(changed.selected).toEqual([]);
  expect(changed.shownIds).toEqual(["source:1:2"]);
  expect(changed.shown.checked).toBe(false);
});

test("unchanged transport snapshots compare by value, including prices and corrected history", () => {
  const row = { id: "same", cost: 9007199254740993n, windows: [{ value: 500 }, null] };
  expect(sameSnapshot(row, structuredClone(row))).toBe(true);
  expect(sameSnapshot(row, { ...row, cost: row.cost - 1n })).toBe(false);
  expect(sameSnapshot(row, { ...row, windows: [{ value: 501 }, null] })).toBe(false);
  expect(sameSnapshot({ missing: undefined }, { other: undefined })).toBe(false);
  expect(sameSnapshot(new Map(), new Map())).toBe(false);
  expect(sameSnapshot(new Date(0), new Date(1))).toBe(false);
  const props = { row, checked: false, save: () => {} };
  const fresh = { ...props, row: structuredClone(row) };
  expect(sameRowProps(props, fresh, ["row"])).toBe(true);
  expect(sameRowProps(props, { ...fresh, save: () => {} }, ["row"])).toBe(false);
  expect(sameRowProps(props, { ...fresh, checked: true }, ["row"])).toBe(false);
  expect(sameRowProps(props, { ...fresh, row: { ...row, revision: 2 } }, ["row"])).toBe(false);
});

test("both clients group runtime waits and errors without double counting a failed member", () => {
  const base = poolStatusCounts(["rotation", "waiting", "error", "disabled"], status => ({ status }));
  const combined = poolStatusCounts(["busy", "cooldown", "quotaWait", "paymentRequired", "unavailable", "draining", "rotation"],
    status => ({ status, hasError: status === "rotation" || status === "unavailable" }), base);
  expect(combined).toEqual({ rotation: 2, waiting: 4, quotaWait: 1, errors: 4, disabled: 2 });
  expect(base).toEqual({ rotation: 1, waiting: 1, quotaWait: 0, errors: 1, disabled: 1 });
  expect(["rotation", "quotaWait", "unavailable", "disabled", undefined].map(poolStatusRank)).toEqual([0, 1, 2, 3, 4]);
  expect(["cooldown", "busy", "waiting", "paymentRequired", "draining"].map(operationalStatusTone))
    .toEqual(["warning", "warning", "warning", "error", "disabled"]);
});

test("native owner pane and both frontends recognize the same sections", () => {
  const native = readFileSync(resolve(root, "desktop/src-tauri/src/launcher/hosted_device/admin_window.rs"), "utf8");
  const variants = native.match(/enum AdminSection\s*\{([^}]+)\}/)?.[1];
  expect(variants).toBeDefined();
  const sections = variants.split(",").map(s => s.trim()).filter(Boolean)
    .map(s => s.replace(/([a-z])([A-Z])/g, "$1-$2").toLowerCase());
  expect(sections.sort()).toEqual([...hostedOwnerSections].sort());
  expect(new Set(hostedOwnerSections).size).toBe(hostedOwnerSections.length);
});

test("native handoff and both clients count connections and expose the same failure codes", () => {
  const native = readFileSync(resolve(root, "crates/relay-core/src/accounts/handoff.rs"), "utf8");
  expect(Number(native.match(/const MAX_ACCOUNTS: usize = (\d+);/)?.[1])).toBe(accountMoveLimit);
  const codes = Array.from(native.matchAll(/pub const \w+: &str = "(account_move_\w+)";/g), match => match[1]);
  expect(codes.sort()).toEqual([...accountMoveErrors].sort());
  const cards = Array.from({ length: 16 }, () => ({ methods: ["codex", "siwc"] }));
  expect(accountMoveTooLarge(cards, card => card.methods.length)).toBe(false);
  expect(accountMoveTooLarge([...cards, cards[0]], card => card.methods.length)).toBe(true);
});

test("menus wrap opened lists, preserve the initial selection and leave unrelated keys alone", () => {
  expect(nextOptionIndex("ArrowUp", 0, 3)).toBe(2);
  expect(nextOptionIndex("ArrowDown", 2, 3)).toBe(0);
  expect(nextOptionIndex("ArrowDown", 1, 3, false)).toBe(1);
  expect(nextOptionIndex("Home", 2, 3)).toBe(0);
  expect(nextOptionIndex("End", 1, 3, false)).toBe(2);
  expect(nextOptionIndex("End", 0, 0)).toBe(-1);
  expect(nextOptionIndex("Escape", 0, 3)).toBe(-1);
});

test("neither client shadows shared translations or loses a native handoff error", async () => {
  const { loadLocale } = await import("../../hosted/web/src/i18n/catalog.ts");
  const { moveErrorLabels } = await import("../../hosted/web/src/i18n/sharedMessages.ts");
  for (const locale of ["en", "ru", "zh-CN"]) {
    const desktop = readLocalePack(locale);
    const hosted = await loadLocale(locale);
    const common = JSON.parse(readFileSync(resolve(shared, `i18n/${locale}.json`), "utf8"));
    const local = JSON.parse(readFileSync(resolve(root, `hosted/web/src/i18n/messages/${locale}.json`), "utf8"));
    for (const section of ["automations", "poolHealth"]) {
      for (const [name, text] of Object.entries(common[section] ?? {})) {
        const key = `${section}.${name}`;
        expect(local[key]).toBeUndefined();
        expect(desktop[section][name]).toBe(text);
        expect(hosted[key]).toBe(text);
      }
    }
    for (const code of accountMoveErrors) {
      const key = moveErrorLabels[code];
      expect(desktop.errors[code]).toBeTruthy();
      expect(hosted[key]).toBeTruthy();
      if (code === "account_move_unavailable" || !common.moveErrors) continue;
      expect(local[key]).toBeUndefined();
      expect(hosted[key]).toBe(common.moveErrors[code]);
      expect(desktop.errors[code]).toBe(common.moveErrors[code]);
    }
  }
});

const clientRoots = clients.map(client => resolve(root, client));
const inside = (file, directory) => file.startsWith(directory + sep);

test("both clients resolve the same shared alias and their own source alias", () => {
  for (const client of clientRoots) {
    const config = JSON.parse(readFileSync(resolve(client, "tsconfig.json"), "utf8"));
    const { paths } = config.compilerOptions;
    expect(paths["@shared/*"].map(path => resolve(client, path))).toEqual([resolve(shared, "*")]);
    expect(paths["@/*"].map(path => resolve(client, path))).toEqual([resolve(client, "src/*")]);
  }
});

function modulePath(file, path) {
  if (path.startsWith("@shared/")) path = resolve(shared, path.slice(8));
  if (path.startsWith("@/")) {
    const client = clientRoots.find(directory => inside(file, directory));
    if (!client) throw new Error(`Client alias outside a client: ${file}`);
    path = resolve(client, "src", path.slice(2));
  }
  return Bun.resolveSync(path, dirname(file));
}

// Follow local runtime imports, including lazy pages, not unused files or types.
function reachable(entries) {
  const visited = new Set(entries);
  for (const file of visited) {
    if (extname(file) === ".json") continue;
    for (const { path } of scan(file).imports) {
      if (!/^(?:\.|@(?:shared)?\/)/.test(path)) continue;
      const dependency = modulePath(file, path.split("?")[0]);
      if ([".css", ".json"].includes(extname(dependency)) || parsers.has(extname(dependency))) visited.add(dependency);
    }
  }
  return visited;
}

test("both production entries consume the shared UI without importing test code", () => {
  // Type-only modules have no runtime exports.
  const exported = sources.filter(file => extname(file) === ".css" || scan(file).exports.length);
  for (const client of clients) {
    const src = resolve(root, client, "src");
    const entry = client === "desktop/frontend" ? "bootstrap.ts" : "main.tsx";
    const graph = reachable([resolve(src, entry)]);
    expect(graph.has(resolve(src, "main.tsx"))).toBe(true);
    const missing = exported.filter(file => !graph.has(file)).map(sharedName);
    expect(missing.sort(), `${client} omitted modules`).toEqual([]);
    // The graph includes the opt-in localhost test branch even when Vite strips it.
    const local = resolve(root, client, client === "desktop/frontend" ? "package.json" : "scripts/local-owner-handoff.mjs");
    const foreign = [...graph].filter(file => !inside(file, src) && !inside(file, shared)
      && file !== local);
    expect(foreign, `${client} foreign runtime dependencies`).toEqual([]);
    expect([...graph].filter(file => inside(file, resolve(shared, "test-fixtures"))), `${client} shipped fixtures`).toEqual([]);
  }
});

test("shared UI runtime imports stay within shared/frontend and React", () => {
  const violations = [];
  for (const file of sources) {
    for (const { path } of scan(file).imports) {
      if (path === "react") continue;
      const target = sharedName(resolve(dirname(file), path));
      if (!path.startsWith(".") || target === ".." || target.startsWith("../") || target.startsWith("test-fixtures/")) {
        violations.push(`${sharedName(file)} -> ${path}`);
      }
    }
  }
  expect(violations).toEqual([]);
});

const transpiler = new Bun.Transpiler({ loader: "ts", trimUnusedImports: true });

// Inspect only bindings still used after stripping types and unused imports.
function* browserImports(file) {
  const js = transpiler.transformSync(readFileSync(file, "utf8"));
  for (const [, names, path] of js.matchAll(/import\s*\{([^}]+)\}\s*from\s*["']([^"']+)["']/g)) {
    for (const binding of names.split(",")) {
      const [name, local = name] = binding.trim().split(/\s+as\s+/);
      yield { name, local, path };
    }
  }
}

test("both application suites use every shared browser scenario", () => {
  expect(fixtures.length).toBeGreaterThan(0);
  for (const client of clients) {
    const e2e = resolve(root, client, "tests/e2e");
    const specs = files(e2e, "**/*.spec.ts");
    expect(specs.length).toBeGreaterThan(0);
    const graph = reachable(specs);
    const missing = new Set(fixtures.flatMap(file => scan(file).exports.map(name => `${sharedName(file)}:${name}`)));
    for (const file of graph) {
      if (!file.endsWith(".ts") || !scan(file).imports.some(item => item.path.includes("/test-fixtures/"))) continue;
      for (const { name, path } of browserImports(file)) {
        if (path.includes("/test-fixtures/")) missing.delete(`${sharedName(modulePath(file, path))}:${name}`);
      }
    }
    expect([...missing], `${client} missing shared scenarios`).toEqual([]);
  }
});
