import type { Plugin } from "vite";

// React publishes CommonJS. Give the minifier shared ESM bindings instead of
// repeating (0, runtime.jsx) and (0, React.useState) in every lazy page.
const bindings = new Map([
  ["react/jsx-runtime", "jsx, jsxs, Fragment"],
  ["react", "createElement, Fragment, useState, useEffect, useLayoutEffect, useMemo, useRef, useCallback, useContext, useId, useSyncExternalStore, lazy, Suspense, memo, forwardRef, createContext"],
]);
const prefix = "\0relay-react:";

export function reactBindings(): Plugin {
  return {
    name: "relay-react-bindings",
    apply: "build",
    enforce: "pre",
    // Pass children directly to React instead of repeating the JSX props
    // wrapper in each lazy page. Inject only referenced bindings: the native
    // bootstrap must still load without React. Dev keeps the refresh transform.
    config: () => ({
      oxc: { jsx: { runtime: "classic", pragma: "__relayCreate", pragmaFrag: "__relayFragment" } },
      build: { rolldownOptions: { transform: { inject: {
        __relayCreate: ["react", "createElement"],
        __relayFragment: ["react", "Fragment"],
      } } } },
    }),
    resolveId(source, importer) {
      if (!bindings.has(source) || !importer || importer.includes("node_modules")) return;
      return /\.[jt]sx?$/.test(importer) ? prefix + source : undefined;
    },
    load(id) {
      if (!id.startsWith(prefix)) return;
      const source = id.slice(prefix.length);
      const names = bindings.get(source);
      if (!names) return;
      // The facade itself imports the original, deduplicated runtime. Forward
      // any other exports unchanged, including future additions to React.
      return `import runtime from "${source}";
        export default runtime;
        export * from "${source}";
        export const { ${names} } = runtime;`;
    },
  };
}
