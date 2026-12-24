import type { Plugin } from "vite";

type ModuleDependencies = { importedIds: readonly string[]; isExternal?: boolean };

export function staticModuleGraph(
  roots: readonly string[],
  lookup: (id: string) => ModuleDependencies | null | undefined,
) {
  const modules = new Set<string>();
  const pending = [...roots];
  while (pending.length) {
    const id = pending.pop()!;
    if (modules.has(id)) continue;
    const info = lookup(id);
    if (!info || info.isExternal) continue;
    modules.add(id);
    pending.push(...info.importedIds);
  }
  return modules;
}

export function startupChunks(): Plugin {
  const bootstrap = new Set<string>();
  const workspace = new Set<string>();
  const connectionDetails = new Set<string>();
  const connectionStyles = new Set<string>();
  const connectionFlows = new Set<string>();
  const connectionTools = new Set<string>();
  let bootstrapEntry = "";
  let workspaceEntry = "";
  let connectionDetailEntries: string[] = [];
  let otherStyledPages: string[] = [];
  return {
    name: "relay-startup-chunks",
    apply: "build",
    config: () => ({ build: { rolldownOptions: { output: { codeSplitting: { groups: [
      { name: "bootstrap", test: (id: string) => bootstrap.has(id), priority: 30 },
      { name: "workspace", test: (id: string) => workspace.has(id), priority: 20 },
      { name: "connection-styles", test: (id: string) => connectionStyles.has(id), priority: 16, includeDependenciesRecursively: false },
      { name: "connection-flows", test: (id: string) => connectionFlows.has(id), priority: 12, includeDependenciesRecursively: false },
      { name: "connection-tools", test: (id: string) => connectionTools.has(id), priority: 12, includeDependenciesRecursively: false },
      { name: "connection-details", test: (id: string) => connectionDetails.has(id), priority: 10 },
    ] } } } } }),
    configResolved(config) {
      const root = config.root.replaceAll("\\", "/");
      bootstrapEntry = `${root}/src/bootstrap.ts`;
      workspaceEntry = `${root}/src/main.tsx`;
      // Coalesce static dependencies already shared by both lazy pages;
      // neither page nor its private dialogs move into startup.
      connectionDetailEntries = [
        `${root}/src/features/relay/pages/pool/PoolPage.tsx`,
        `${root}/src/features/relay/pages/connections/ConnectionsPage.tsx`,
      ];
      otherStyledPages = [
        `${root}/src/features/relay/pages/usage/UsagePage.tsx`,
        `${root}/src/features/relay/pages/hosted/HostedServerPage.tsx`,
      ];
    },
    buildStart() {
      bootstrap.clear();
      workspace.clear();
      connectionDetails.clear();
      connectionStyles.clear();
      connectionFlows.clear();
      connectionTools.clear();
    },
    buildEnd(error) {
      if (error) return;
      for (const root of [bootstrapEntry, workspaceEntry]) {
        if (!this.getModuleInfo(root)) this.error(`Missing startup module: ${root}`);
      }
      const lookup = (id: string) => this.getModuleInfo(id);
      for (const id of staticModuleGraph([bootstrapEntry], lookup)) bootstrap.add(id);
      for (const id of staticModuleGraph([workspaceEntry], lookup)) {
        // Keep the native loader independent and preserve main's dynamic-entry facade.
        if (id !== workspaceEntry && !bootstrap.has(id)) workspace.add(id);
      }
      const [pool, connections] = connectionDetailEntries.map(entry => staticModuleGraph([entry], lookup));
      // Compress the lazy workspace page styles together without moving any
      // page JS, startup CSS or independently loaded dialogs into this group.
      for (const page of [pool, connections, staticModuleGraph(otherStyledPages, lookup)]) {
        for (const id of page ?? []) {
          if (id.endsWith(".css") && !workspace.has(id) && !bootstrap.has(id)) connectionStyles.add(id);
        }
      }
      for (const id of pool ?? []) {
        if (connections?.has(id) && !bootstrap.has(id) && !workspace.has(id)) connectionDetails.add(id);
      }
      // Access and Connections already load connection-details. Keep their
      // account picker and source helpers there instead of a second tiny chunk.
      for (const id of connections ?? []) {
        if (/\/relay\/(?:accountPlanModel|sourceUrl)\.ts$/.test(id)) connectionDetails.add(id);
      }
      // Sign-in and import share a lazy flow. Pulling a dependency used by
      // another entry into this chunk would also preload both dialogs there.
      const flows: string[] = [];
      const otherEntries: string[] = [];
      for (const id of this.getModuleIds()) {
        // The launch dialog, Pool and Usage already load connection-details.
        // Avoid two extra requests for the picker wrapper and the formatter.
        if (/\/relay\/(?:pages\/overview\/OverviewActions\.tsx|usageFormatting\.ts)$/.test(id)) connectionDetails.add(id);
        const info = lookup(id);
        if (!info?.isEntry && !info?.dynamicImporters.length) continue;
        if (/\/connections\/(?:ImportDialog|OAuthDialogs)\.tsx$/.test(id)) flows.push(id);
        else otherEntries.push(id);
      }
      // The dialogs and Connections already load the same notes and transfer
      // helpers. Share one lazy file without pulling either entry into the other.
      const shared = staticModuleGraph(otherEntries.filter(id => id !== connectionDetailEntries[1]), lookup);
      for (const id of staticModuleGraph(flows, lookup)) {
        if (shared.has(id)) continue;
        if (connections?.has(id)) connectionTools.add(id);
        else connectionFlows.add(id);
      }
    },
  };
}
