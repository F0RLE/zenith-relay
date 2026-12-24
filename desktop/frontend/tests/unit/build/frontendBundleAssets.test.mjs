import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { startupAssets } from "../../../../../scripts/check/frontend-bundle-assets.mjs";
import { staticModuleGraph, startupChunks } from "../../../build/startupChunks.ts";
import { minifyStartup } from "../../../build/minifyStartup.mjs";
import { reactBindings } from "../../../build/reactBindings.ts";
import viteConfig from "../../../vite.config.ts";

test("production React bindings reuse the original runtime and leave dependencies alone", () => {
  const plugin = reactBindings();
  expect(plugin.apply).toBe("build");
  for (const source of ["react", "react/jsx-runtime"]) {
    const id = plugin.resolveId(source, "/app/src/main.tsx");
    expect(id).toBeTruthy();
    expect(plugin.resolveId(source, "/shared/frontend/ui/SelectionCheck.tsx")).toBe(id);
    expect(plugin.resolveId(source, id)).toBeUndefined();
    expect(plugin.resolveId(source, "/app/node_modules/react-dom/index.js")).toBeUndefined();
    expect(plugin.load(id)).toContain(`export * from "${source}"`);
  }
  expect(plugin.resolveId("react-dom", "/app/src/main.tsx")).toBeUndefined();
});

test("Markdown descriptions share their reader without absorbing Help or application pages", () => {
  const group = viteConfig.build.rolldownOptions.output.codeSplitting.groups.find(group => group.name === "markdown");
  for (const path of [
    "src/features/relay/components/MarkdownDescription.tsx",
    "src/features/relay/components/ReadOnlyMarkdown.ts",
  ]) {
    expect(group.test.test(`/app/${path}`)).toBe(true);
    expect(group.test.test(`C:/app/${path}`.replaceAll("/", "\\"))).toBe(true);
  }
  for (const path of [
    "src/features/relay/help/HelpCenter.tsx",
    "src/features/relay/pages/connections/ImportDialog.tsx",
    "src/main.tsx",
    "src/i18n/locales/en.json",
    "node_modules/react-dom/client.js",
  ]) expect(group.test.test(`/app/${path}`)).toBe(false);
});

test("helpers shared by lazy pages stay out of startup unless a startup module imports them", () => {
  const root = "/app";
  const main = `${root}/src/main.tsx`;
  const bootstrap = `${root}/src/bootstrap.ts`;
  const value = `${root}/src/features/relay/usageFormatting.ts`;
  const clock = `/shared/frontend/hooks/useRelativeTimeClock.ts`;
  const sourceUrl = `${root}/src/features/relay/sourceUrl.ts`;
  const economics = `${root}/src/features/relay/accountEconomics.ts`;
  const proxies = `${root}/src/features/relay/hooks/useProxyPool.ts`;
  const modules = {
    [main]: { importedIds: ["react"], dynamicImports: ["pool", "connections", "usage"] },
    [bootstrap]: { importedIds: ["native"] },
    [value]: { importedIds: ["formatting"] },
    [clock]: { importedIds: ["react"] },
    [sourceUrl]: { importedIds: [] },
    [economics]: { importedIds: ["billing"] },
    [proxies]: { importedIds: ["proxy-checks"] },
    formatting: { importedIds: [] }, react: { importedIds: [] },
    billing: { importedIds: [] }, "proxy-checks": { importedIds: [] },
    native: { importedIds: [] },
    pool: { importedIds: [value, clock, economics, proxies] },
    connections: { importedIds: [clock, sourceUrl, proxies] },
    usage: { importedIds: [value] },
  };
  const plugin = startupChunks();
  plugin.configResolved({ root });
  plugin.buildStart();
  plugin.buildEnd.call({ getModuleIds: () => [], getModuleInfo: id => modules[id], error: message => { throw Error(message); } }, null);
  const groups = plugin.config().build.rolldownOptions.output.codeSplitting.groups;
  const workspace = groups.find(group => group.name === "workspace");
  expect(workspace.test("react")).toBe(true);
  for (const id of [value, clock, sourceUrl, "formatting", economics, proxies, "billing", "proxy-checks", "native", "pool", main]) {
    expect(workspace.test(id)).toBe(false);
  }
});

test("startup grouping follows static dependencies through cycles and ignores external modules", () => {
  const modules = {
    main: { importedIds: ["react", "shared", "external"], dynamicImports: ["settings"] },
    react: { importedIds: [] },
    shared: { importedIds: ["main"] },
    external: { importedIds: [], isExternal: true },
    settings: { importedIds: ["markdown"] },
  };
  expect([...staticModuleGraph(["main"], id => modules[id])].sort()).toEqual(["main", "react", "shared"]);
});

test("the lazy connection companion shares the picker and usage helper without absorbing pages", () => {
  const root = "/app";
  const main = `${root}/src/main.tsx`;
  const bootstrap = `${root}/src/bootstrap.ts`;
  const pool = `${root}/src/features/relay/pages/pool/PoolPage.tsx`;
  const connections = `${root}/src/features/relay/pages/connections/ConnectionsPage.tsx`;
  const picker = `${root}/src/features/relay/pages/overview/OverviewActions.tsx`;
  const usage = `${root}/src/features/relay/usageFormatting.ts`;
  const modules = {
    [main]: { importedIds: ["react", "base.css"], dynamicImports: [pool, connections] },
    [bootstrap]: { importedIds: ["native"] },
    [pool]: { importedIds: ["react", "details", "pool-only", "pool.css", usage] },
    [picker]: { dynamicImporters: [main], importedIds: ["details"] },
    [usage]: { importedIds: ["formatter"] },
    [connections]: { importedIds: ["react", "details", "connections-only", "proxy.css", "base.css"], dynamicImports: ["import-dialog"] },
    "proxy.css": { importedIds: [] }, "pool.css": { importedIds: [] }, "base.css": { importedIds: [] },
    [`${root}/src/features/relay/pages/usage/UsagePage.tsx`]: { importedIds: ["usage.css", "usage-only", "base.css", "details", usage] },
    [`${root}/src/features/relay/pages/hosted/HostedServerPage.tsx`]: { importedIds: ["server.css"] },
    "usage.css": { importedIds: [] }, "usage-only": { importedIds: [] }, "server.css": { importedIds: [] },
    details: { importedIds: ["formatter"] }, formatter: { importedIds: [] },
    react: { importedIds: [] }, native: { importedIds: [] },
    "pool-only": { importedIds: [] }, "connections-only": { importedIds: [] }, "import-dialog": { importedIds: [] },
  };
  const plugin = startupChunks();
  plugin.configResolved({ root });
  plugin.buildStart();
  const flows = ["ImportDialog", "OAuthDialogs"].map(name => `${root}/connections/${name}.tsx`);
  for (const id of flows) modules[id] = { dynamicImporters: [connections], importedIds: ["flow-only", "connections-only", "details"] };
  modules["flow-only"] = { importedIds: [] };
  plugin.buildEnd.call({
    getModuleIds: () => Object.keys(modules),
    getModuleInfo: id => ({ dynamicImporters: [], isEntry: [pool, connections, main, bootstrap].includes(id), ...modules[id] }),
    error: message => { throw Error(message); },
  }, null);
  const groups = plugin.config().build.rolldownOptions.output.codeSplitting.groups;
  const dialogs = groups.find(group => group.name === "connection-flows");
  const styles = groups.find(group => group.name === "connection-styles");
  expect(Object.keys(modules).filter(styles.test)).toEqual(["proxy.css", "pool.css", "usage.css", "server.css"]);
  expect(dialogs.includeDependenciesRecursively).toBe(false);
  expect(Object.keys(modules).filter(dialogs.test)).toEqual([...flows, "flow-only"]);
  const tools = groups.find(group => group.name === "connection-tools");
  expect(tools.includeDependenciesRecursively).toBe(false);
  expect(Object.keys(modules).filter(tools.test)).toEqual(["connections-only"]);
  const companion = groups.find(group => group.name === "connection-details");
  for (const id of ["details", "formatter", picker, usage]) {
    expect(companion.test(id)).toBe(true);
    expect(groups.find(group => group.name === "workspace").test(id)).toBe(false);
  }
  for (const id of [main, bootstrap, pool, connections, "react", "native", "pool-only", "connections-only", "import-dialog"]) {
    expect(companion.test(id)).toBe(false);
  }
  plugin.buildStart();
  expect(styles.test("proxy.css")).toBe(false);
  expect(companion.test("details")).toBe(false);
  expect(dialogs.test("flow-only")).toBe(false);
  expect(tools.test("connections-only")).toBe(false);
});

test("production minifies the independent startup watchdog without bundling dependencies", async () => {
  const publicDir = fileURLToPath(new URL("../../../public", import.meta.url));
  const original = await readFile(new URL("../../../public/startup.js", import.meta.url), "utf8");
  const plugin = minifyStartup();
  const emitted = [];
  const watched = [];
  expect(plugin.apply).toBe("build");
  plugin.configResolved({ publicDir });
  await plugin.generateBundle.call({
    addWatchFile: path => watched.push(path), emitFile: asset => emitted.push(asset),
    error: message => { throw Error(message); },
  });
  expect(watched).toHaveLength(1);
  expect(emitted).toHaveLength(1);
  expect(emitted[0].fileName).toBe("startup.js");
  expect(emitted[0].type).toBe("asset");
  expect(emitted[0].source.length).toBeLessThan(original.length);
  for (const event of ["zenith-startup-ready", "zenith-startup-phase", "zenith:html-start", "splash-reload"]) {
    expect(emitted[0].source).toContain(event);
  }
  expect(emitted[0].source).not.toMatch(/\b(?:import|require)\s*\(/);
});

test("the loader graph stays separate from the workspace and its lazy pages", () => {
  const modules = {
    bootstrap: { importedIds: ["native"], dynamicImports: ["main"] },
    native: { importedIds: [] },
    main: { importedIds: ["native", "react"], dynamicImports: ["usage"] },
    react: { importedIds: [] },
    usage: { importedIds: [] },
  };
  const lookup = id => modules[id];
  const loader = staticModuleGraph(["bootstrap"], lookup);
  const workspace = [...staticModuleGraph(["main"], lookup)].filter(id => id !== "main" && !loader.has(id));
  expect([...loader].sort()).toEqual(["bootstrap", "native"]);
  expect(workspace).toEqual(["react"]);
});

test("startup budgets include the eager UI, its CSS and shared imports, but not lazy pages", () => {
  expect(startupAssets({
    "index.html": { file: "loader.js", dynamicImports: ["src/main.tsx"] },
    "src/main.tsx": { file: "main.js", css: ["main.css"], imports: ["shared", "index.html"], dynamicImports: ["settings"] },
    shared: { file: "shared.js", css: ["main.css"], imports: ["index.html"] },
    settings: { file: "settings.js", css: ["settings.css"] },
  })).toEqual(["loader.js", "main.js", "main.css", "shared.js"]);
});

test("a missing UI entry or static dependency fails the budget check", () => {
  expect(() => startupAssets({ "index.html": { file: "loader.js" } })).toThrow("src/main.tsx");
  expect(() => startupAssets({
    "index.html": { file: "loader.js" },
    "src/main.tsx": { file: "main.js", imports: ["missing"] },
  })).toThrow("missing");
});
